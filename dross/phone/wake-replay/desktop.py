"""Build the finite A6003 wake desktop from the current checkout. No disk or network service.
Use the actual pinned ARM64 Servo image and its normal launcher + fault supervisor, not a stand-in.
The decoder's sole input is its private capture peer. Nothing here triggers a Browser launch.
"""
import hashlib, subprocess, sys
from pathlib import Path

def build(root,out,browser):
    sys.path[:0]=[str(root/'rv64'),str(root/'desktop/tools')]
    import module, desktop_graph
    raw=browser.read_bytes()
    if hashlib.sha256(raw).hexdigest()!='5797267724f67859823096546a6c47b5487fc3bd86c2ba5f5d456c235348d931':raise ValueError('wrong AArch64 Browser')
    names=['oscar-windowd','oscar-launcher','oscar-native-supervisor'];target=out/'desktop-cargo'
    subprocess.run(['cargo','build','--locked','--offline','--release','--manifest-path','desktop/Cargo.toml','--target','aarch64-unknown-none','--target-dir',target,'--features','oscar-desktop-native/native,oscar-launcher/native,oscar-native-supervisor/native','-p','oscar-desktop-native','-p','oscar-launcher','-p','oscar-native-supervisor',*[v for n in names for v in ('--bin',n)]],cwd=root,check=True)
    mods=[]
    for n,blob in [(n,(target/'aarch64-unknown-none/release'/n).read_bytes()) for n in names]+[('oscar-browser-window',raw)]:
        path=out/(n+'.elf');path.write_bytes(module.compact(blob));mods.append(f'{n}={path}')
    grants=[]
    for role,(name,rel) in desktop_graph.BROWSER_ASSETS.items():
        mods.append(f'{name}={root/rel}');grants.append(f'@module/{name}={role}')
    # No pointer/input producer in this finite graph: the only action tested is live speech.
    config='''channel desktopseat
channel desktopctl
channel launcher
native oscar-windowd @desktopseat=input @desktopctl=control @display=display %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=$display-offset %scale=3 @launcher=launcher
native oscar-launcher @launcher=windowd @unix-grants=shell-grants @module/oscar-native-supervisor=module/oscar-native-supervisor @module/oscar-browser-window=module/oscar-browser-window @module/noto-sans=file/NotoSans-Regular.ttf %gpu-software=1'''+ ' '+' '.join(grants)+' '+desktop_graph.browser_words()+'\n'
    return mods,config.encode()
