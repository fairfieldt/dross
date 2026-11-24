//! C++ ownership adapter for TransportNative; no POSIX descriptor conversions.
#![allow(unsafe_code)]
use core::ffi::c_void;
use crate::{Attachment, transport_native::TransportNative};
use ladybird_dross_platform::OwnedHandle;
unsafe fn slice<'a,T>(p: *const T, n: usize) -> &'a [T] { if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p,n) } } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_adopt(channel: u32) -> *mut TransportNative {
    TransportNative::new(unsafe { OwnedHandle::from_raw(channel as i32) }).map_or(core::ptr::null_mut(), |t| Box::into_raw(Box::new(t)))
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_pair(remote: *mut u32) -> *mut TransportNative {
    match TransportNative::create_paired() { Ok((t,h)) => { unsafe { *remote = h.into_raw() as u32; } Box::into_raw(Box::new(t)) }, Err(_) => core::ptr::null_mut() }
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_destroy(t: *mut TransportNative) { if !t.is_null() { drop(unsafe { Box::from_raw(t) }); } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_open(t: &TransportNative) -> bool { t.is_open() }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_eof(t: &TransportNative) -> bool { t.incoming_eof() }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_post(t: &TransportNative, bytes: *const u8, size: usize, handles: *const u32, count: usize) -> bool {
    let attachments = unsafe { slice(handles,count) }.iter().map(|&h| Attachment::from_handle(unsafe { OwnedHandle::from_raw(h as i32) })).collect();
    t.post_message_wait(unsafe { slice(bytes,size) }.to_vec(), attachments).is_ok()
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_flush(t: &TransportNative) { t.flush(); }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_close(t: &TransportNative, flush: bool) { if flush { t.close_after_sending_all_pending_messages(); } else { t.close(); } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_notification(t: &TransportNative) -> u32 { t.notification_handle() as u32 }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_wait(t: &TransportNative, deadline: u64) { t.wait_until_readable((deadline != u64::MAX).then_some(deadline)); }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_interrupt(t: &TransportNative) { t.interrupt_wait_until_readable(); }
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_receive(t: &TransportNative, context: *mut c_void, callback: unsafe extern "C" fn(*mut c_void,*const u8,usize,*const u32,usize)) -> bool {
    let Some(message) = t.try_receive() else { return false; };
    let (bytes,attachments) = message.into_parts();
    let handles: Vec<_> = attachments.into_iter().map(|a| a.into_handle().into_raw() as u32).collect();
    unsafe { callback(context,bytes.as_ptr(),bytes.len(),handles.as_ptr(),handles.len()); } true
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_observe(t: &TransportNative, context: *mut c_void, callback: Option<unsafe extern "C" fn(*mut c_void,*const u8,usize)>) {
    let context = context as usize;
    t.set_incoming_message_observer(callback.map(|f| Box::new(move |bytes: &[u8]| unsafe { f(context as *mut c_void,bytes.as_ptr(),bytes.len()) }) as _));
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_synchronize(t: &TransportNative, context: *mut c_void, callback: unsafe extern "C" fn(*mut c_void,*const u8,usize,*const u32,usize)) {
    t.synchronize(|message| {
        let (bytes,attachments) = message.into_parts();
        let handles: Vec<_> = attachments.into_iter().map(|a| a.into_handle().into_raw() as u32).collect();
        unsafe { callback(context,bytes.as_ptr(),bytes.len(),handles.as_ptr(),handles.len()); }
    });
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn ladybird_ipc_native_release(t: &TransportNative, channel: *mut u32) -> bool {
    match t.release_for_transfer() { Ok(h) => { unsafe { *channel = h.into_raw() as u32; } true }, Err(_) => false }
}
