# Visible contact window

This user-only revision adds the existing `display` capability and its kernel
width/height/stride/offset/format metadata to the finite contact checker.
It requires the actual1080×2280 BGRA display and validates the complete mapped
extent before any sensor operation. It changes no sensor/kernel/GPU policy.

After successful Configure, it maps the existing display, fills active pixels
green, and draws large black `DRAG`, `THEN`, `LIFT` text. The eight-second window
begins after painting and the device fence. Offset/row padding are preserved.
NoFrame/full/contact accounting and the24-row log bound remain unchanged.

The existing Display mapping owns `fbcon::Claim`, as in the passed Turnip
presentation path. Logs continue offscreen. After the capture, including a
poll failure, explicit VM_UNMAP releases that claim and the kernel redraws its
retained console before the cached summary is printed. No framebuffer readback
copy, GPU initialization, new syscall or unqualified display operation is used.

Config uses `@display=display %width=$display-width %height=$display-height
%stride=$display-stride %offset=$display-offset %format=$display-format` in
addition to the unchanged Cold5 authority. Root must fresh-pack the module with
the qualified reporting kernel/init/DTB and request user readiness before boot.
