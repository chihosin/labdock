// Offline compatibility check using the installed LuCI JS runtime and a saved status.
// Usage: node tools/lab/luci-runtime.cjs PRIVATE_RESOURCE_DIR PRIVATE_STATUS_JSON [BOOTSTRAP_CSS_DIR]
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const {chromium} = require('playwright');

const [resources, snapshot, theme] = process.argv.slice(2);
const data = JSON.parse(readFileSync(snapshot));
const groups = new Set(data.interfaces.map(row => row.group_id || row.id));
assert(data.running && groups.size && !data.draining);
const assets = new Map(['luci', 'rpc', 'ui', 'form', 'validation', 'uci', 'fs', 'cbi', 'view/meshbus/labdock']
    .map(name => ['/assets/' + name + '.js', readFileSync(join(resources, name + '.js'))]));
assert(assets.get('/assets/view/meshbus/labdock.js').equals(
    readFileSync('packaging/openwrt/luci/root/www/luci-static/resources/view/meshbus/labdock.js')));

async function exercise(browser, readonly, late) {
    const page = await browser.newPage({ serviceWorkers: 'block' });
    const errors = [];
    let seen = 0;
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/*', async route => {
        const request = route.request(), path = new URL(request.url()).pathname;
        if (path === '/') {
            const env = { scriptname:'/cgi-bin/luci', resource:'/assets', ubuspath:'/ubus',
                nodespec:{satisfied:true, readonly}, sessionid:'0'.repeat(32) };
            // A cold view module can arrive after LuCI has started its poll loop.
            const load = 'L.require("view.meshbus.labdock");';
            const start = late ? 'document.addEventListener("luci-loaded", function(){' + load + '});' : load;
            const body = '<!doctype html><meta charset="utf-8"><div id="maincontent" class="container"><div id="view"></div></div>' +
                '<script src="/assets/cbi.js"></script><script src="/assets/luci.js"></script>' +
                '<script>window.L=new LuCI(' + JSON.stringify(env) + ');' + start + '</script>';
            return route.fulfill({contentType:'text/html', body});
        }
        if (assets.has(path))
            return route.fulfill({contentType:'text/javascript', body:assets.get(path)});
        if (request.method() !== 'POST') return route.abort();
        const reply = msg => {
            let value = {};
            if (msg.params?.[1] === 'meshbus.labdock') {
                if (msg.params[2] === 'clients') {
                    assert(!readonly);
                    value = {ok:true,revision:data.revision,clients:[
                        {id:'sample',ip:'100.64.0.3',name:'Sample',code:'123-456',seconds:88},
                        {id:'paired',ip:'100.64.0.4',name:'Computer'}
                    ]};
                } else {
                    assert.equal(msg.params[2], 'status');
                    seen++;
                    value = data;
                }
            }
            return {jsonrpc:'2.0', id:msg.id, result:[0,value]};
        };
        const msg = request.postDataJSON();
        return route.fulfill({json:Array.isArray(msg) ? msg.map(reply) : reply(msg)});
    });
    await page.goto('http://luci.test/');
    page.setDefaultTimeout(5000);
    await page.getByText('运行中', {exact:true}).waitFor().catch(err => {
        throw Error(errors[0] || err.message);
    });
    if (theme) {
        await page.addStyleTag({content:readFileSync(join(theme, 'cascade.css'), 'utf8')});
        await page.evaluate(dark => { document.documentElement.dataset.darkmode = String(dark); }, late);
    }
    await page.getByText('设备', {exact:true}).click();
    assert.equal(await page.getByRole('checkbox').count(), groups.size);
    assert.equal(await page.getByRole('checkbox').first().isEnabled(), !readonly);
    const grid = page.locator('.labdock-devices');
    assert.equal(await grid.locator('tbody').count(), groups.size);
    assert.equal(await grid.locator('tbody tr').count(), data.interfaces.length);
    if (theme) {
        const rows = await grid.locator('tbody tr').evaluateAll(list => list.map(row => row.offsetHeight));
        assert(rows.every(h => h > 0 && h <= 84), 'Check desktop device row density');
        await page.setViewportSize({width:375, height:844});
        await page.addStyleTag({content:readFileSync(join(theme, 'mobile.css'), 'utf8')});
        assert(await page.evaluate(() => document.body.scrollWidth <= window.innerWidth));
        assert(await grid.getByRole('checkbox').first().isVisible());
    }
    if (data.history?.length) {
        await page.getByText('任务', {exact:true}).click();
        await page.getByRole('searchbox').fill('历史');
        assert.equal(await page.getByText('历史 · 已完成', {exact:true}).count(), data.history.length);
        await page.getByText('详情', {exact:true}).first().click();
        await page.getByText('历史回执', {exact:true}).waitFor({timeout:3000});
        await page.getByText('设备', {exact:true}).click();
    }
    if (!readonly) {
        await page.getByText('编辑别名').first().click();
        await page.getByText('取消', {exact:true}).first().click();
        await page.getByRole('button',{name:'客户端',exact:true}).click();
        for (const width of [375, 980]) {
            await page.setViewportSize({width, height:844});
            const actions = page.locator('.labdock-client-actions');
            await actions.first().waitFor();
            assert(await actions.evaluateAll(([pending, paired]) => {
                const [approve, reject] = pending.children;
                return paired.children.length === 1 && approve.offsetTop === reject.offsetTop &&
                    paired.offsetHeight <= paired.firstChild.offsetHeight + 1 &&
                    document.body.scrollWidth <= window.innerWidth;
            }));
        }
        await page.getByText('批准配对',{exact:true}).click();
        await page.getByText('核对配对码 123-456').waitFor();
        await page.getByText('取消', {exact:true}).first().click();
        const previous = seen;
        await page.waitForTimeout(6000);
        assert(seen > previous);
    }
    assert.deepEqual(errors, []);
    console.log('Firmware runtime passed', late ? 'after luci-loaded' : 'immediate', readonly ? 'read-only' : 'management', seen, 'status requests');
    await page.close();
}
(async () => {
    const browser = await chromium.launch({ channel:'chrome', headless:true });
    try {
        for (const late of [true, false])
            for (const readonly of [true, false]) await exercise(browser, readonly, late);
    } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exitCode = 1; });
