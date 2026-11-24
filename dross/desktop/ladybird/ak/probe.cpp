#include <AK/ConditionVariable.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Mutex.h>
#include <AK/Random.h>
#include <AK/StackInfo.h>
#include <AK/String.h>
#include <AK/ThreadID.h>
#include <AK/Utf16String.h>
#include <pthread.h>
#include <dross/native_vm.h>
#include <stdint.h>
#include <stdio.h>

static AK::Mutex lock;
static unsigned count;
static AK::ThreadID main_id;
static void* worker(void*)
{
    VERIFY(AK::ThreadID::current() != main_id);
    AK::StackInfo stack;
    int local;
    VERIFY(reinterpret_cast<FlatPtr>(&local) >= stack.base());
    VERIFY(reinterpret_cast<FlatPtr>(&local) < stack.top());
    for (unsigned i = 0; i < 1000; ++i) {
        lock.lock();
        ++count;
        lock.unlock();
    }
    return nullptr;
}
static void check_sparse_pages(unsigned char* base, size_t size)
{
    unsigned char* pages[] = {base, base + size / 2, base + size - DROSS_VM_PAGE_SIZE};
    for (auto* page : pages) {
        VERIFY(dross_vm_commit(page, DROSS_VM_PAGE_SIZE, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
        VERIFY(page[0] == 0 && page[DROSS_VM_PAGE_SIZE - 1] == 0);
        page[0] = 0x5a;
        page[DROSS_VM_PAGE_SIZE - 1] = 0xa5;
    }
    for (auto* page : pages) {
        VERIFY(page[0] == 0x5a && page[DROSS_VM_PAGE_SIZE - 1] == 0xa5);
        VERIFY(dross_vm_decommit(page, DROSS_VM_PAGE_SIZE) == 0);
        VERIFY(dross_vm_commit(page, DROSS_VM_PAGE_SIZE, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
        VERIFY(page[0] == 0 && page[DROSS_VM_PAGE_SIZE - 1] == 0);
    }
}

static void check_cages()
{
    // Match the pinned LibGC cell heap and primitive storage address requirements.
    constexpr size_t gib = size_t(1) << 30;
    constexpr size_t heap_size = 32 * gib;
    constexpr size_t low_guard = 4 * gib;
    constexpr size_t high_guard = 2 * 1024 * 1024;
    constexpr size_t oversized = heap_size * 2;
    auto* reservation = static_cast<unsigned char*>(dross_vm_reserve(nullptr, oversized));
    VERIFY(reservation);
    auto heap_address = (reinterpret_cast<uintptr_t>(reservation) + heap_size - 1) & ~(heap_size - 1);
    auto* heap = reinterpret_cast<unsigned char*>(heap_address);
    auto* guarded_start = heap;
    auto* guarded_end = heap + heap_size;
    if (guarded_start != reservation)
        VERIFY(dross_vm_release(reservation, guarded_start - reservation) == 0);
    auto* end = reservation + oversized;
    if (guarded_end != end)
        VERIFY(dross_vm_release(guarded_end, end - guarded_end) == 0);
    VERIFY((heap_address & (heap_size - 1)) == 0);
    constexpr size_t primitive_size = size_t(4) << 40;
    constexpr size_t primitive_guard = 32 * gib;
    auto* primitive = static_cast<unsigned char*>(dross_vm_reserve(nullptr, primitive_size + primitive_guard));
    VERIFY(primitive);
    check_sparse_pages(heap + low_guard, heap_size - low_guard - high_guard);
    check_sparse_pages(primitive, primitive_size);
    VERIFY(dross_vm_release(primitive, primitive_size + primitive_guard) == 0);
    VERIFY(dross_vm_release(guarded_start, heap_size) == 0);
}

extern "C" int ladybird_ak_probe()
{
    check_cages();
    auto json = MUST(AK::JsonValue::from_string("{\"answer\":42,\"text\":\"A\\ud83d\\ude00\",\"n\":1.25}"sv));
    VERIFY(json.is_object());
    VERIFY(AK::JsonValue::from_string("{invalid}"sv).is_error());
    VERIFY(AK::String::from_utf8("\xff"sv).is_error());
    VERIFY(json.as_object().get_double_with_precision_loss("n"sv).value() == 1.25);
    VERIFY(json.as_object().get_integer<int>("answer"sv).value() == 42);
    auto serialized = json.serialized();
    VERIFY(MUST(AK::JsonValue::from_string(serialized)).is_object());
    auto text = MUST(AK::String::from_utf8("A\xf0\x9f\x98\x80"sv));
    auto utf16 = AK::Utf16String::from_utf8(text);
    VERIFY(utf16.length_in_code_units() == 3);
    VERIFY(utf16.to_well_formed_utf8() == text);
    u8 random[64];
    AK::fill_with_random(random);
    unsigned nonzero = 0;
    for (auto byte : random) nonzero |= byte;
    VERIFY(nonzero);
    main_id = AK::ThreadID::current();
    pthread_t threads[4];
    for (auto& thread : threads) VERIFY(pthread_create(&thread, nullptr, worker, nullptr) == 0);
    for (auto& thread : threads) VERIFY(pthread_join(thread, nullptr) == 0);
    VERIFY(count == 4000);
    return 0;
}
