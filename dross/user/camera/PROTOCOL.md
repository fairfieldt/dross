# Camera service

A camera's owner offers two names through the service broker, both speaking `PROTOCOL_CAMERA` (`OCAM`,
major 1, in `protocol/schema.def`) in the common 32-byte service framing:

| Name | Rule | Answers |
| --- | --- | --- |
| `camera` | `camera:camera` | everything below |
| `camera/status` | `camera/status:camera` | `STATUS` only; anything else is `DENIED` |

Give `camera` only to programs meant to see through the camera. On the desktop the launcher holds both in
its view and passes `camera` to programs whose `apps.conf` line lists `camera`; the tray gets
`camera/status` for its indicator.

## Requests

| Ordinal | Body | Reply after the status word |
| --- | --- | --- |
| `DESCRIBE` 0 | none | mode count, then that many modes |
| `STATUS` 1 | none | `streaming` (u32, 0 or 1), frames delivered since the service started (u64) |
| `START` 2 | mode index (u32) | buffer count (u32), the mode; one Memory handle per buffer |
| `FRAME` 3 | wait in milliseconds (u32, at most 2000) | buffer index (u32), sequence (u64), capture time in monotonic ns (u64) |
| `STOP` 4 | none | none |
| `CONTROLS` 5 | none | the controls |
| `SET_CONTROLS` 6 | the controls | the controls as the camera now has them |

A mode is six u32 words: width, height, row stride, format, frame bytes, frames per 1000 seconds. The only
format is `NV12`: `height` rows of luma, then `height / 2` rows of interleaved Cb and Cr, every row `stride`
bytes. Every reply begins with a status word (i32); a failed one carries nothing else.

The controls are four u32 words: auto-exposure (0 or 1), scene white balance (0 or 1), low light (0 or 1) and
the lights' mains frequency (50 or 60). They belong to the camera, not to a connection: a change takes effect at
once on a session that is on and holds for later sessions until the service restarts. Defaults: auto-exposure,
scene white balance and low light on, 60 Hz. Low light lets auto-exposure halve the frame rate in a dark room for
longer exposures. Auto-exposure off holds exposure and gain where they are. Scene white balance is the camera's
correction by scene content, on top of its usual automatic white balance. A camera without controls answers
`CONTROLS` with the defaults and `SET_CONTROLS` with `UNSUPPORTED`.

## Streaming

One client streams at a time. `START` turns the camera on and returns its frame buffers as read-only,
mappable Memory; a second client's `START` is `LIMIT` until the first stops. `FRAME` waits for the newest
frame the client has not had, names the buffer holding it, and gives the buffer of the client's previous
frame back to the camera, so a frame's pixels are stable only until the next `FRAME`. Frames nobody asks for
are dropped, never queued. `TIMED_OUT` means no frame arrived in the wait.

The camera goes off on `STOP`, and also when the streaming client's connection closes, so a program that
exits or crashes cannot leave it on. After a session the owner stops writing that session's buffers: the
next session gets fresh memory. `STATUS.streaming` is true exactly while a client's session is on.

`BAD_STATE`: `FRAME` or `STOP` without a session, `START` during one's own, or a second `FRAME` before the
first is answered. `UNAVAILABLE`: the camera could not start.

## Code

`client.rs` is a blocking client, `server.rs` the non-blocking service loop over a `Backend`, and `fake.rs` a
backend with a moving test pattern. `camera-fake` serves it where there is no camera and `camera-check`
exercises the rules above; `test-service.py` runs both in a QEMU guest:

```
channel camadmin
channel camview
channel camdenied
broker @camadmin=admin/camera @camview=view/check %rules/check=camera:camera,camera/status:camera @camdenied=view/other %rules/other=camera/status:camera
native camera-fake @camadmin=services
native-check camera-check 0 @camview=view @camdenied=denied
```

On the M2 Air the backend is `apple-isp` (`user/apple-isp`).
