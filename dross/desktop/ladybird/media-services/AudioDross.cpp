// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/Math.h>
#include <AK/Mutex.h>
#include <AK/Weakable.h>
#include <AK/WeakPtr.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibThreading/Thread.h>
#include <AudioServer/PlatformAudio.h>

extern "C" {
int ladybird_audio_devices(u32* channels, u32* rate);
void* ladybird_audio_output_create(int* error);
int ladybird_audio_output_connect(void*);
i64 ladybird_audio_output_queued(void*);
int ladybird_audio_output_write(void*, float const*, size_t, double);
void ladybird_audio_output_discard(void*);
void ladybird_audio_output_destroy(void*);
void* ladybird_audio_input_create(u32* channels, u32* rate, int* error);
ssize_t ladybird_audio_input_read(void*, float*, size_t);
void ladybird_audio_input_destroy(void*);
}

namespace Audio {
using ControlPromise = Core::ThreadedPromise<void>;

class OutputStateNative final : public AtomicRefCounted<OutputStateNative> {
public:
    enum class Operation { Resume, Drain, Discard, Volume, Notify };
    struct Command { Operation operation; RefPtr<ControlPromise> promise; double volume { 1 }; };
    OutputStateNative(void* output, OutputState state, u32 latency, PlaybackStream::AudioDataRequestCallback callback)
        : output(output), loop(Core::EventLoop::current()), callback(move(callback)), playing(state == OutputState::Playing)
        , target_frames(clamp<u32>(static_cast<u64>(latency) * 48, 480, 24000)) { }
    ~OutputStateNative() { ladybird_audio_output_destroy(output); }
    ErrorOr<void> start()
    {
        thread = TRY(Threading::Thread::try_create("Native Audio Output"sv, [self = NonnullRefPtr(*this)] { return self->run(); }));
        return thread->try_start();
    }
    void stop()
    {
        { MutexLocker lock(mutex); stopped = true; wake.signal(); }
        if (thread && thread->needs_to_be_joined())
            (void)thread->join();
        thread = nullptr;
    }
    NonnullRefPtr<ControlPromise> control(Operation operation, double volume = 1)
    {
        auto promise = ControlPromise::create();
        { MutexLocker lock(mutex);
            if (stopped) { complete(promise, ECANCELED); return promise; }
            if (operation == Operation::Volume && (!isfinite(volume) || volume < 0 || volume > 1)) {
                complete(promise, EINVAL); return promise;
            }
            commands.append({ operation, promise, volume }); wake.signal();
        }
        return promise;
    }
    void notify()
    {
        MutexLocker lock(mutex);
        if (!stopped) commands.append({ Operation::Notify, nullptr });
        wake.signal();
    }
    Function<void(int)> on_ready;
    Function<void()> on_lost;
private:
    void complete(NonnullRefPtr<ControlPromise> promise, int error = 0)
    {
        loop.deferred_invoke([promise = move(promise), error] {
            if (error) promise->reject(Error::from_errno(error));
            else promise->resolve();
        });
    }
    void ready(int error)
    {
        loop.deferred_invoke([self = NonnullRefPtr(*this), error] {
            auto callback = move(self->on_ready);
            if (callback) callback(error);
        });
    }
    void wait()
    {
        MutexLocker lock(mutex);
        if (!stopped && commands.is_empty()) wake.wait_for(AK::Duration::from_milliseconds(5));
    }
    bool should_stop() { MutexLocker lock(mutex); return stopped; }
    intptr_t run()
    {
        int failure = 0;
        while (!should_stop()) {
            auto result = ladybird_audio_output_connect(output);
            if (result == 1) break;
            if (result < 0) { failure = -result; break; }
            wait();
        }
        if (should_stop()) failure = ECANCELED;
        ready(failure);
        Vector<NonnullRefPtr<ControlPromise>> drains;
        Vector<float> buffer;
        Vector<float> pending;
        buffer.resize(960); // Ten milliseconds of native 48 kHz stereo.
        bool awaiting_data = false;
        double volume = 1;
        auto finish_drains = [&](int error = 0) {
            for (auto& promise : drains) complete(move(promise), error);
            drains.clear();
        };
        while (!failure && !should_stop()) {
            Vector<Command> current;
            { MutexLocker lock(mutex); current = move(commands); }
            for (auto& command : current) {
                switch (command.operation) {
                case Operation::Resume:
                    finish_drains(); playing = true; awaiting_data = false;
                    complete(command.promise.release_nonnull()); break;
                case Operation::Drain:
                    playing = false; drains.append(command.promise.release_nonnull()); break;
                case Operation::Discard:
                    playing = false; pending.clear(); ladybird_audio_output_discard(output);
                    finish_drains(); complete(command.promise.release_nonnull()); break;
                case Operation::Volume:
                    volume = command.volume; complete(command.promise.release_nonnull()); break;
                case Operation::Notify:
                    awaiting_data = false; break;
                }
            }
            auto queued = ladybird_audio_output_queued(output);
            if (queued == -EAGAIN) { wait(); continue; }
            if (queued < 0) { failure = -queued; break; }
            if (!playing && pending.is_empty() && queued == 0) finish_drains();
            if (playing && !awaiting_data && pending.is_empty() && static_cast<u64>(queued) < target_frames) {
                auto samples = callback(buffer.span(), MonotonicTime::now() + AK::Duration::from_time_units(queued, 1, 48000));
                auto count = min(samples.size(), buffer.size()) & ~static_cast<size_t>(1);
                pending.clear();
                for (auto sample : samples.trim(count)) pending.append(sample);
                awaiting_data = count < buffer.size();
            }
            if (!pending.is_empty()) {
                auto result = ladybird_audio_output_write(output, pending.data(), pending.size(), volume);
                if (result < 0) { failure = -result; break; }
                if (result != 1) pending.clear(); // Full retries the same samples; restart gaps consume them.
            }
            wait();
        }
        ladybird_audio_output_discard(output);
        finish_drains(failure ? failure : ECANCELED);
        Vector<Command> remaining;
        { MutexLocker lock(mutex); stopped = true; remaining = move(commands); }
        for (auto& command : remaining)
            if (command.promise) complete(command.promise.release_nonnull(), failure ? failure : ECANCELED);
        if (failure && failure != ECANCELED)
            loop.deferred_invoke([self = NonnullRefPtr(*this)] { if (self->on_lost) self->on_lost(); });
        return 0;
    }
    void* output;
    Core::EventLoop& loop;
    PlaybackStream::AudioDataRequestCallback callback;
    RefPtr<Threading::Thread> thread;
    Mutex mutex;
    ConditionVariable wake { mutex };
    Vector<Command> commands;
    bool stopped { false };
    bool playing;
    u32 target_frames;
};

class NativePlayback final : public PlaybackStream, public Weakable<NativePlayback> {
public:
    explicit NativePlayback(NonnullRefPtr<OutputStateNative> state) : state(move(state)) { }
    virtual ~NativePlayback() override { state->stop(); }
    virtual SampleSpecification sample_specification() const override { return { 48000, ChannelMap::stereo() }; }
    virtual NonnullRefPtr<ControlPromise> resume() override { return state->control(OutputStateNative::Operation::Resume); }
    virtual NonnullRefPtr<ControlPromise> drain_buffer_and_suspend() override { return state->control(OutputStateNative::Operation::Drain); }
    virtual NonnullRefPtr<ControlPromise> discard_buffer_and_suspend() override { return state->control(OutputStateNative::Operation::Discard); }
    virtual void notify_data_available() override { state->notify(); }
    virtual NonnullRefPtr<ControlPromise> set_volume(double volume) override
    {
        return state->control(OutputStateNative::Operation::Volume, volume);
    }
    NonnullRefPtr<OutputStateNative> state;
};

NonnullRefPtr<PlaybackStream::CreatePromise> create_platform_playback_stream(OutputState initial, u32 latency, PlaybackStream::AudioDataRequestCallback callback)
{
    int error = 0;
    auto* output = ladybird_audio_output_create(&error);
    if (!output) return PlaybackStream::CreatePromise::rejected(Error::from_errno(error));
    auto state = make_ref_counted<OutputStateNative>(output, initial, latency, move(callback));
    auto stream = adopt_ref(*new NativePlayback(state));
    auto promise = PlaybackStream::CreatePromise::construct();
    state->on_ready = [stream, promise](int error) mutable {
        if (error) promise->reject(Error::from_errno(error));
        else promise->resolve(NonnullRefPtr<PlaybackStream>(stream));
    };
    state->on_lost = [weak = stream->make_weak_ptr()] { if (weak && weak->on_output_lost) weak->on_output_lost(); };
    auto result = state->start();
    if (result.is_error()) {
        state->on_ready = nullptr;
        promise->reject(result.release_error());
    }
    return promise;
}

class NativeRecord final : public RecordStream, public Weakable<NativeRecord> {
    class State final : public AtomicRefCounted<State> {
    public:
        State(void* input, SampleSpecification specification, RecordCallback callback)
            : input(input), specification(move(specification)), callback(move(callback)), loop(Core::EventLoop::current()) { }
        ~State() { if (input) ladybird_audio_input_destroy(input); }
        intptr_t run()
        {
            Vector<float> buffer;
            buffer.resize(960 * specification.channel_count());
            while (!stopped.load()) {
                auto samples = ladybird_audio_input_read(input, buffer.data(), buffer.size());
                if (samples == -EAGAIN || samples == 0) { (void)usleep(5000); continue; }
                if (samples < 0) {
                    loop.deferred_invoke([self = NonnullRefPtr(*this), revoked = samples == -EACCES] { if (self->on_lost) self->on_lost(revoked); });
                    break;
                }
                callback({ reinterpret_cast<u8 const*>(buffer.data()), static_cast<size_t>(samples) * sizeof(float) }, specification);
            }
            return 0;
        }
        void* input;
        SampleSpecification specification;
        RecordCallback callback;
        Core::EventLoop& loop;
        Atomic<bool> stopped { false };
        Function<void(bool)> on_lost;
    };
public:
    NativeRecord(void* input, SampleSpecification specification, RecordCallback callback)
        : state(make_ref_counted<State>(input, move(specification), move(callback))) { }
    ErrorOr<void> start()
    {
        state->on_lost = [weak = make_weak_ptr()](bool revoked) {
            if (!weak) return;
            auto& callback = revoked ? weak->on_capture_revoked : weak->on_capture_lost;
            if (callback) callback();
        };
        thread = TRY(Threading::Thread::try_create("Native Audio Input"sv, [state = state] { return state->run(); }));
        return thread->try_start();
    }
    virtual ~NativeRecord() override
    {
        state->stopped.store(true);
        if (thread && thread->needs_to_be_joined()) (void)thread->join();
        ladybird_audio_input_destroy(state->input);
        state->input = nullptr;
    }
    virtual SampleSpecification const& sample_specification() const override { return state->specification; }
private:
    NonnullRefPtr<State> state;
    RefPtr<Threading::Thread> thread;
};

NonnullRefPtr<RecordStream::CreatePromise> create_platform_record_stream(SampleSpecification const&, u32, StringView device_id, RecordStream::RecordCallback callback)
{
    if (!device_id.is_empty() && device_id != "native-microphone"sv)
        return RecordStream::CreatePromise::rejected(Error::from_errno(ENODEV));
    int error = 0;
    u32 channels = 0, rate = 0;
    auto* input = ladybird_audio_input_create(&channels, &rate, &error);
    if (!input) return RecordStream::CreatePromise::rejected(Error::from_errno(error));
    ChannelMap map = channels == 1 ? ChannelMap::mono() : channels == 2 ? ChannelMap::stereo() : channels == 4 ? ChannelMap::quadrophonic() : channels == 6 ? ChannelMap::surround_5_1() : channels == 8 ? ChannelMap::surround_7_1() : ChannelMap::invalid();
    if (!map.is_valid()) {
        ladybird_audio_input_destroy(input);
        return RecordStream::CreatePromise::rejected(Error::from_errno(ENOTSUP));
    }
    auto stream = adopt_ref(*new NativeRecord(input, { rate, map }, move(callback)));
    auto result = stream->start();
    if (result.is_error()) return RecordStream::CreatePromise::rejected(result.release_error());
    return RecordStream::CreatePromise::resolved(NonnullRefPtr<RecordStream>(stream));
}

void watch_platform_audio_devices(AudioDeviceListCallback callback)
{
    struct Watch final : RefCounted<Watch> {
        AudioDeviceListCallback callback;
        RefPtr<Core::Timer> timer;
        int flags { -1 };
        u32 channels { 0 }, rate { 0 };
        void update()
        {
            u32 next_channels = 0, next_rate = 0;
            auto next = ladybird_audio_devices(&next_channels, &next_rate);
            if (next < 0) { callback(Error::from_errno(-next)); return; }
            if (next == flags && channels == next_channels && rate == next_rate) return;
            flags = next; channels = next_channels; rate = next_rate;
            AudioDeviceEnumeration devices;
            if (flags & 1) devices.outputs.append({ "native-audio", "Audio output", "native-audio", 48000, 2, true });
            if (flags & 2) devices.inputs.append({ "native-microphone", "Microphone", "native-microphone", rate, channels, true });
            callback(move(devices));
        }
    };
    auto watch = adopt_ref(*new Watch);
    watch->callback = move(callback);
    watch->timer = Core::Timer::create_repeating(AK::Duration::from_seconds(1), [watch] { watch->update(); });
    watch->update();
}
}
