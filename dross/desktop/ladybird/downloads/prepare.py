#!/usr/bin/env python3
"""Keep the original downloader and publish completed bytes to a picked File."""
from pathlib import Path

HERE = Path(__file__).resolve().parent

def write(path, text):
    if not path.exists() or path.read_text() != text:
        path.write_text(text)

def install(webview, upstream=None):
    upstream = upstream or HERE.parent / 'target/upstream/Libraries/LibWebView'
    for name in ['NativeDownload.h', 'NativeDownload.cpp']:
        write(webview / name, (HERE / name).read_text())
    path = webview / 'FileDownloader.cpp'
    text = (upstream / 'FileDownloader.cpp').read_text()
    text = '#include <LibWebView/NativeDownload.h>\n' + text
    text = text.replace('struct FileDownloader::ActiveDownload {', 'struct FileDownloader::ActiveDownload {\n    bool native_copy_pending { false };')
    before = '    auto temporary_destination = temporary_destination_for(download.destination, download_id);'
    assert text.count(before) == 1
    text = text.replace(before, '''    auto native_temporary = NativeDownloads::is_destination(download.destination)
        ? NativeDownloads::temporary_destination(download.destination)
        : ErrorOr<LexicalPath>(temporary_destination_for(download.destination, download_id));
    if (native_temporary.is_error()) {
        fail_download(download_id, MUST(String::formatted("Unable to prepare download: {}", native_temporary.error())));
        return download_id;
    }
    auto temporary_destination = native_temporary.release_value();''')
    before = '''    active->file = nullptr;

    if (auto result = move_to_destination(*download, active->temporary_destination, active->may_replace_destination); result.is_error()) {'''
    assert text.count(before) == 1
    text = text.replace(before, '''    if (active->native_copy_pending)
        return;
    active->file = nullptr;
    if (NativeDownloads::is_destination(download->destination)) {
        active->native_copy_pending = true;
        // The response is complete and the selected grant is being consumed.
        // Network resume no longer applies during publication; cancellation is
        // still checked between bounded copies.
        download->can_resume = false;
        NativeDownloads::finish(download->destination, active->temporary_destination,
            [weak = make_weak_ptr(), id] {
                if (!weak) return false;
                auto* download = weak->mutable_download_or_null(id);
                return download && download->status == DownloadStatus::InProgress;
            },
            [weak = make_weak_ptr(), id](ErrorOr<void> result) mutable {
                if (weak) weak->complete_download(id, move(result));
            });
        return;
    }
    complete_download(id, move_to_destination(*download, active->temporary_destination, active->may_replace_destination));
}

void FileDownloader::complete_download(u64 id, ErrorOr<void> result)
{
    auto* download = mutable_download_or_null(id);
    if (!download || download->status != DownloadStatus::InProgress)
        return;
    if (result.is_error()) {''')
    before = '''void FileDownloader::discard_active_download(u64 id)
{
    auto* active = active_download(id);'''
    assert text.count(before) == 1
    text = text.replace(before, '''void FileDownloader::discard_active_download(u64 id)
{
    if (auto* download = mutable_download_or_null(id))
        NativeDownloads::cancel(download->destination);
    auto* active = active_download(id);''')
    # A saved capability is process-local. Resume after restart requires a fresh
    # user selection; callers rebind before invoking the original resume path.
    text += '''
namespace WebView {
ErrorOr<void> FileDownloader::set_native_download_destination(u64 id, LexicalPath destination)
{
    auto* download = mutable_download_or_null(id);
    if (!download || download->status != DownloadStatus::Paused)
        return Error::from_errno(EINVAL);
    if (!NativeDownloads::has_destination(destination))
        return Error::from_errno(EBADF);
    if (download->destination.string() != destination.string())
        NativeDownloads::cancel(download->destination);
    download->destination = move(destination);
    download->error = {};
    persist_download_snapshot(id, PersistUrgency::Immediate);
    notify_download_updated(*download);
    return {};
}
}
'''
    assert 'bool native_copy_pending' in text
    write(path, text)
    path = webview / 'FileDownloader.h'
    text = (upstream / 'FileDownloader.h').read_text().replace('    void finish_download(u64 id);', '''    void finish_download(u64 id);
    ErrorOr<void> set_native_download_destination(u64 id, LexicalPath);''')
    text = text.replace('    struct ActiveDownload;', '    void complete_download(u64 id, ErrorOr<void>);\n    struct ActiveDownload;')
    write(path, text)
