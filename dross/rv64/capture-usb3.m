// Capture only the explicitly authorized USB3 Digital Audio device. Never query
// the device list or a default input. Build on macOS:
// clang -O2 -framework CoreAudio -framework CoreFoundation -framework AVFoundation capture-usb3.m -o capture-usb3
#include <CoreAudio/CoreAudio.h>
#import <AVFoundation/AVFoundation.h>
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdatomic.h>

#define RATE 48000
#define MAX_SECONDS 30
#define MAX_ROWS 10000
static float samples[RATE * MAX_SECONDS * 2];
struct row { unsigned frames; double sample_time; unsigned long long ns; };
static struct row rows[MAX_ROWS];
static unsigned used, count;
static atomic_int failed;
static mach_timebase_info_data_t tb;

static AudioDeviceID target(void) {
    // USB serial and interface from this exact capture adapter. A replacement
    // adapter deliberately fails closed until this identity is updated.
    CFStringRef uid = CFSTR("AppleUSBAudioEngine:UltraSemi:USB3 Video:90372982:3");
    AudioDeviceID id = kAudioObjectUnknown;
    UInt32 size = sizeof(id);
    AudioObjectPropertyAddress p = {kAudioHardwarePropertyTranslateUIDToDevice,
        kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &p, sizeof(uid), &uid, &size, &id)
        || id == kAudioObjectUnknown) return kAudioObjectUnknown;
    CFStringRef name = NULL;
    size = sizeof(name); p.mSelector = kAudioObjectPropertyName;
    if (AudioObjectGetPropertyData(id, &p, 0, NULL, &size, &name) || !name)
        return kAudioObjectUnknown;
    int same = CFEqual(name, CFSTR("USB3 Digital Audio"));
    CFRelease(name);
    return same ? id : kAudioObjectUnknown;
}
static OSStatus input(AudioObjectID id, const AudioTimeStamp *now,
    const AudioBufferList *in, const AudioTimeStamp *stamp,
    AudioBufferList *out, const AudioTimeStamp *out_stamp, void *context) {
    (void)id; (void)now; (void)out; (void)out_stamp; (void)context;
    if (atomic_load(&failed)) return noErr;
    unsigned n;
    if (in->mNumberBuffers == 1 && in->mBuffers[0].mNumberChannels == 2) {
        n = in->mBuffers[0].mDataByteSize / 8;
    } else if (in->mNumberBuffers == 2 && in->mBuffers[0].mNumberChannels == 1
        && in->mBuffers[1].mNumberChannels == 1
        && in->mBuffers[0].mDataByteSize == in->mBuffers[1].mDataByteSize) {
        n = in->mBuffers[0].mDataByteSize / 4;
    } else { atomic_store(&failed, 1); return noErr; }
    if (used + n > RATE * MAX_SECONDS || count >= MAX_ROWS
        || !(stamp->mFlags & kAudioTimeStampSampleTimeValid)
        || !(stamp->mFlags & kAudioTimeStampHostTimeValid)) {
        atomic_store(&failed, 1); return noErr;
    }
    if (in->mNumberBuffers == 1) {
        memcpy(samples + used * 2, in->mBuffers[0].mData, n * 8);
    } else {
        const float *l = in->mBuffers[0].mData, *r = in->mBuffers[1].mData;
        for (unsigned i = 0; i < n; i++) {
            samples[(used + i) * 2] = l[i]; samples[(used + i) * 2 + 1] = r[i];
        }
    }
    rows[count++] = (struct row){n, stamp->mSampleTime,
        stamp->mHostTime * tb.numer / tb.denom};
    used += n;
    return noErr;
}
int main(int argc, char **argv) {
    int check = argc == 2 && !strcmp(argv[1], "--check");
    if (!check && argc != 3) { fputs("usage: capture-usb3 --check | SECONDS PREFIX\n", stderr); return 2; }
    AudioDeviceID id = target();
    if (id == kAudioObjectUnknown) { fputs("USB3 Digital Audio unavailable\n", stderr); return 1; }
    AVAuthorizationStatus auth = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    fprintf(stderr, "audio authorization %ld (3=authorized); USB3 Digital Audio resolved\n", (long)auth);
    if (check) { puts("no input opened"); return 0; }
    if (auth != AVAuthorizationStatusAuthorized) {
        fputs("audio capture permission required\n", stderr); return 1;
    }
    char *end; double seconds = strtod(argv[1], &end);
    if (*end || seconds < 1 || seconds > MAX_SECONDS - 1) return 2;
    AudioObjectPropertyAddress p = {kAudioDevicePropertyStreamFormat,
        kAudioObjectPropertyScopeInput, kAudioObjectPropertyElementMain};
    AudioStreamBasicDescription f; UInt32 size = sizeof(f);
    if (AudioObjectGetPropertyData(id, &p, 0, NULL, &size, &f)
        || f.mFormatID != kAudioFormatLinearPCM || !(f.mFormatFlags & kAudioFormatFlagIsFloat)
        || f.mBitsPerChannel != 32 || f.mChannelsPerFrame != 2 || f.mSampleRate != RATE) {
        fputs("USB3 Digital Audio needs float32 stereo at 48000 Hz\n", stderr); return 1;
    }
    char path[4096];
    if (snprintf(path, sizeof(path), "%s.f32", argv[2]) >= (int)sizeof(path)) return 2;
    FILE *raw = fopen(path, "wbx");
    if (!raw) { perror(path); return 1; }
    if (snprintf(path, sizeof(path), "%s.times", argv[2]) >= (int)sizeof(path)) return 2;
    FILE *times = fopen(path, "wx");
    if (!times) { perror(path); fclose(raw); return 1; }
    mach_timebase_info(&tb);
    alarm(15); // Bound any CoreAudio registration/stop failure.
    AudioDeviceIOProcID proc;
    OSStatus status = AudioDeviceCreateIOProcID(id, input, NULL, &proc);
    if (status) { fprintf(stderr, "create target IOProc: %d\n", status); return 1; }
    status = AudioDeviceStart(id, proc);
    if (!status) {
        alarm((unsigned)seconds + 5);
        fputs("capturing USB3 Digital Audio\n", stderr);
        usleep((useconds_t)(seconds * 1000000));
        status = AudioDeviceStop(id, proc);
    }
    AudioDeviceDestroyIOProcID(id, proc);
    alarm(0);
    fwrite(samples, 8, used, raw);
    for (unsigned i = 0; i < count; i++)
        fprintf(times, "%u %.0f %llu\n", rows[i].frames, rows[i].sample_time, rows[i].ns);
    int io_failed = ferror(raw) || ferror(times);
    fclose(raw); fclose(times);
    fprintf(stderr, "frames %u buffers %u status %d failed %d\n", used, count, status, atomic_load(&failed));
    return status || atomic_load(&failed) || io_failed || !used;
}
