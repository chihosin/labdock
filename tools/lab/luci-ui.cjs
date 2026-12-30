// Render the shipped view with a controlled LuCI boundary. No router access.
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { chromium } = require('playwright');
const source = readFileSync('packaging/openwrt/luci/root/www/luci-static/resources/view/labdock.js', 'utf8');

async function run(browser, write) {
    const page = await browser.newPage({ viewport: { width: 360, height: 740 } });
    const errors = [];
    page.on('pageerror', e => errors.push(e));
    await page.evaluate(async ({ source, write }) => {
        const row = { id: 'serial-one', group_id: 'serial-one', alias: '<img src=x onerror=alert(1)>', state: 'online', published: true };
        window.data = {
            serial_transport: {available:true, enabled:false, listening:false, port:48200, tcp:0, quic:0},
            running: true, ok: true, revision: 'first', interfaces: [row, { ...row, id: 'probe-one', alias: '调试口' }],
            history: [{ id: 'old-boot', archived: true, programmed: false, verification: 'rom_md5', state: 'succeeded' }],
            tasks: [{ id: 'task', programmed: true, verification: 'readback', state: 'succeeded' }],
            events: [{ time: 1, action: 'start' }], pending: 0
        };
        window.calls = [];
        let reads = 0;
        const rpc = { declare: d => async (...args) => {
            if (d.method === 'clients') return {ok:true,revision:window.data.revision,clients:[
                {id:'req',name:'lab',ip:'100.64.0.5',code:'111-222',seconds:97},
                {id:'old',name:'<script>',ip:'100.64.0.7'}
            ]};
            if (d.method === 'status') { reads++; return structuredClone(window.data); }
            if (d.method === 'serial_transport') {
                window.data.serial_transport.enabled = window.data.serial_transport.listening = args[1];
            }
            window.calls.push([d.method, ...args]);
            return {ok:true};
        } };
        const ui = {
            showModal(title, children) {
                const d = document.createElement('dialog');
                d.append(title, ...children);
                document.body.append(d);
                d.showModal();
            },
            hideModal() { document.querySelector('dialog').remove(); }
        };
        const poll = { add(f, seconds) { if (seconds !== 5) throw Error(); window.refresh = f; if (write) f(); } };
        const view = new Function('view', 'rpc', 'poll', 'ui', 'L', source)(
            {extend: v => v}, rpc, poll, ui, {hasViewPermission: () => write});
        document.body.append(await view.render());
        if (reads !== 1) throw Error("Expected one initial status request");
    }, { source, write });
    const click = name => page.getByRole('button', { name, exact: true }).first().click({timeout:3000});
    const contains = async text => assert.ok((await page.locator('body').innerText()).includes(text), text);
    assert.equal(await page.locator('.labdock-header h2').innerText(), 'LabDock');
    await contains(write ? '读写' : '只读');
    await contains('UDP 监听');
    assert.equal(await page.getByText('启用 QUIC', {exact:true}).count(), Number(write));
    if (write) {
        await click('启用 QUIC');
        await contains('端口 48200');
        await page.evaluate(async () => { window.data.serial_transport.quic = 1; await window.refresh(); });
        assert.ok(await page.getByText('关闭 QUIC', {exact:true}).isDisabled());
        await page.evaluate(async () => { window.data.serial_transport.quic = 0; await window.refresh(); });
        await click('关闭 QUIC');
        await contains('未监听');
        assert.deepEqual(await page.evaluate(() => window.calls.splice(0)), [
            ['serial_transport', 'first', true], ['serial_transport', 'first', false]
        ]);
    }
    await click('设备');
    assert.equal(await page.locator('img').count(), 0);
    const check = page.getByRole('checkbox');
    assert.equal(await check.count(), 1);
    assert.equal(await check.isEnabled(), write);
    await page.getByRole('searchbox').fill('probe-one');
    await contains('serial-one');
    const group = page.locator('.labdock-devices tbody');
    assert.equal(await group.count(), 1);
    assert.equal(await group.locator('tr').count(), 2);
    assert.equal(await group.locator('.labdock-publish').getAttribute('rowspan'), '2');
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= window.innerWidth));
    await page.evaluate(async () => { window.data.interfaces[0].pending = true; await window.refresh(); });
    const first = group.locator('tr').first();
    assert.match(await first.innerText(), /待核实 · 暂不可用/);
    assert.doesNotMatch(await first.innerText(), /空闲/);
    await page.evaluate(async () => { window.data.interfaces[0].pending = false; await window.refresh(); });
    if (write) {
        await click('编辑别名');
        await page.locator('dialog input').fill('区域 A');
        await click('确认');
        await check.uncheck();
        await contains('待暂停');
        await click('预览变更');
        await contains('暂停 serial-one');
        await click('确认');
        assert.deepEqual(await page.evaluate(() => window.calls), [
            ['alias', 'first', 'serial-one', '区域 A'], ['publish', 'first', '[]']
        ]);
        await check.uncheck();
        await page.evaluate(async () => { window.data.revision = 'next'; await window.refresh(); });
        await contains('配置已变化');
        assert.ok(await check.isChecked());
        await page.getByRole('searchbox').fill('');
        await page.evaluate(async () => {
            window.data.mode = 'auto';
            window.data.interfaces.pop();
            await window.refresh();
        });
        await check.uncheck();
        await page.evaluate(async () => {
            window.data.interfaces.push({id:'serial-new', name:'USB Single Serial (1a86:55d3)', state:'online', published:true});
            await window.refresh();
        });
        await contains('远端占用时才打开');
        await contains('1a86:55d3');
        assert.equal(await check.count(), 2);
        assert.ok(await check.first().isChecked());
        assert.ok(await check.last().isChecked());
        await check.first().uncheck();
        await click('预览变更');
        await click('确认');
        assert.deepEqual(await page.evaluate(() => JSON.parse(window.calls.at(-1)[2])), {
            known:['serial-one','serial-new'], enabled:['serial-new']
        });
    } else {
        assert.equal(await page.getByText('编辑别名').count(), 0);
    }
    await page.setViewportSize({width:1120,height:840});
    await click('任务');
    await click('详情');
    await page.evaluate(() => window.refresh());
    await contains('任务未确认启动');
    await contains('readback');
    await contains('历史');
    await page.getByRole('searchbox').fill('old-boot');
    await click('详情');
    await contains('rom_md5');
    await contains('内容已匹配');
    await click('日志');
    await contains('启动服务');
    if (write) {
        await click('客户端');
        await contains('已配对');
        assert.equal(await page.getByText('修改角色',{exact:true}).count(), 0);
        for (const width of [360, 980]) {
            await page.setViewportSize({width, height:740});
            assert(await page.evaluate(() => {
                const [approve, reject, revoke] = document.querySelectorAll('.labdock-client-actions button');
                return approve.offsetTop === reject.offsetTop && revoke.parentElement.children.length === 1 &&
                    document.body.scrollWidth <= window.innerWidth;
            }));
        }
        await click('批准配对');
        await contains('核对配对码 111-222');
        assert.equal(await page.locator('dialog select').count(), 0);
        await click('确认');
        assert.deepEqual(await page.evaluate(()=>window.calls.at(-1).slice(2)), ['approve','req','111-222']);
        await click('拒绝');
        await click('确认');
        assert.deepEqual(await page.evaluate(()=>window.calls.at(-1).slice(2)), ['reject','req','111-222']);
        await click('撤销');
        await click('确认');
        assert.deepEqual(await page.evaluate(()=>window.calls.at(-1).slice(2)), ['revoke','old','']);
    } else assert.equal(await page.getByText('客户端',{exact:true}).count(),0);
    await click('概览');
    await page.evaluate(async () => { window.data.draining = true; window.data.pending = 1; await window.refresh(); });
    assert.equal(await page.getByText('停止服务',{exact:true}).count(), 0);
    await page.evaluate(async () => { window.data = {}; await window.refresh(); });
    await contains('读取失败');
    await click('设备');
    assert.ok(await check.first().isDisabled());
    assert.deepEqual(errors, []);
    await page.close();
}
(async () => {
    const browser = await chromium.launch({ channel: 'chrome', headless: true });
    try {
        for (const write of [false, true]) await run(browser, write);
        console.log('LuCI read-only, editing, conflicts, stale, job detail and responsive layout passed');
    } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exitCode = 1; });
