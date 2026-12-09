// Run against a served build with Playwright and both browsers installed.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { chromium, webkit } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const url = process.argv[2] || 'http://127.0.0.1:8765/index.html';
const original = '# Heading\r\n\r\nSome **bold** words and café.\r\n\r\n- list\r\n';
async function check(type) {
    const browser = await type.launch({headless:true});
    try {
        const page=await browser.newPage({viewport:{width:1000,height:760},acceptDownloads:true});
        const errors=[];
        page.on('pageerror',error=>errors.push(error.message));
        page.on('dialog',dialog=>dialog.accept(dialog.type()==='prompt'?'export.md':undefined));
        await page.goto(url);
        await page.waitForFunction(()=>!document.querySelector('#status'));
        assert.equal(await page.locator('#main').evaluate(c=>c.getContext('2d').getImageData(3,3,1,1).data[3]),255);
        async function open(name,bytes){
            const chooser=page.waitForEvent('filechooser');
            await page.keyboard.press('Control+o');
            await (await chooser).setFiles({name,mimeType:'text/markdown',buffer:Buffer.from(bytes)});
            await page.waitForFunction(name=>document.title.includes(name),name);
        }
        async function download(key,name){
            const waiting=page.waitForEvent('download');
            await page.keyboard.press(key);
            const download=await waiting;
            assert.equal(download.suggestedFilename(),name);
            return fs.readFileSync(await download.path(),'utf8');
        }
        await open('test.md',original);
        await page.keyboard.press('Control+End');
        await page.keyboard.type(' Extra text');
        const saved=await download('Control+s','test.md');
        assert.equal(saved,original.replace('- list','- list Extra text'));
        // Reopen actual exported bytes and save again. CRLF, Markdown markup and UTF-8 survive.
        await open('reopened.md',saved);
        assert.equal(await download('Control+s','reopened.md'),saved);
        await page.keyboard.press('Control+End');
        await page.keyboard.insertText(' é');
        const exported=await download('Control+Shift+s','export.md');
        assert.equal(exported,saved.replace('Extra text','Extra text é'));
        assert.deepEqual(errors,[]);
        console.log(`${type.name()}: canvas, file chooser, Markdown editing, CRLF/UTF-8 save, reopen and save-as passed`);
    } finally {await browser.close()}
}
(async()=>{for(const type of [chromium,webkit])await check(type)})().catch(error=>{console.error(error);process.exitCode=1});
