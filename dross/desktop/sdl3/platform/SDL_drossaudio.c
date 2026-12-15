/* SDL's audio driver on the launcher's audio view: 48 kHz S16 stereo, which SDL converts to. Without a view there is
   no audio device, and a program plays silent. */
#include "SDL_internal.h"

#ifdef SDL_AUDIO_DRIVER_PRIVATE

#include "audio/SDL_sysaudio.h"
#include "dross.h"

struct SDL_PrivateAudioData {
	Uint8 *buffer;
};

static bool DROSSAUDIO_OpenDevice (SDL_AudioDevice *device)
{
	device->spec.format = SDL_AUDIO_S16LE;
	device->spec.channels = 2;
	device->spec.freq = 48000;
	device->sample_frames = 960;
	SDL_UpdatedAudioDeviceFormat (device);
	device->hidden = SDL_calloc (1, sizeof (*device->hidden));
	if (!device->hidden)
		return false;
	device->hidden->buffer = SDL_calloc (1, device->buffer_size);
	if (!device->hidden->buffer)
		return false;
	return oscar_sdl_audio_open () ? true : SDL_SetError ("No audio service");
}

static void DROSSAUDIO_CloseDevice (SDL_AudioDevice *device)
{
	if (device->hidden)
	{
		oscar_sdl_audio_close ();
		SDL_free (device->hidden->buffer);
		SDL_free (device->hidden);
		device->hidden = NULL;
	}
}

static bool DROSSAUDIO_WaitDevice (SDL_AudioDevice *device)
{
	oscar_sdl_audio_wait ();
	return true;
}

static Uint8 *DROSSAUDIO_GetDeviceBuf (SDL_AudioDevice *device, int *size) { return device->hidden->buffer; }

static bool DROSSAUDIO_PlayDevice (SDL_AudioDevice *device, const Uint8 *buffer, int size)
{
	return oscar_sdl_audio_write (buffer, size);
}

static bool DROSSAUDIO_Init (SDL_AudioDriverImpl *impl)
{
	if (!oscar_sdl_audio_available ())
		return false;
	impl->OpenDevice = DROSSAUDIO_OpenDevice;
	impl->CloseDevice = DROSSAUDIO_CloseDevice;
	impl->WaitDevice = DROSSAUDIO_WaitDevice;
	impl->GetDeviceBuf = DROSSAUDIO_GetDeviceBuf;
	impl->PlayDevice = DROSSAUDIO_PlayDevice;
	impl->OnlyHasDefaultPlaybackDevice = true;
	return true;
}

AudioBootStrap PRIVATEAUDIO_bootstrap = {"dross", "Dross audio driver", DROSSAUDIO_Init, false, false};

#endif
