'use strict';
'require view';
'require rpc';
'require poll';
'require ui';

// SPDX-FileCopyrightText: 2026 Chiho Sin
// SPDX-License-Identifier: GPL-3.0-or-later

function method(name, params) {
    return rpc.declare({ object: 'labdock', method: name, params: params, expect: { '': {} } });
}
var consoleCall = method('console', ['payload']);
var statusCall = method('status', []);
var clientsCall = method('clients', []);
var mutations = {
    client: method('client', ['revision', 'action', 'id', 'code']),
    alias: method('alias', ['revision', 'id', 'value']),
    publish: method('publish', ['revision', 'ids']),
    serial_transport: method('serial_transport', ['revision', 'enabled']),
    drain: method('drain', ['revision']),
    stop: method('stop', ['revision']),
    start: method('start', [])
};
var actions = { serial_transport: '更新串口传输', client: '更新客户端配对', alias: '修改别名', publish: '更新发布范围', drain: '开始排空', stop: '停止服务', start: '启动服务' };
var errors = {
    udp_unavailable: '无法监听 UDP，请检查端口和隧道。',
    tunnel_unavailable: '隧道不可用，当前仅支持 TCP。',
    unavailable: '当前版本不支持 QUIC。',
    expired: '请求已过期或客户端已断开，请重新配对。',
    wrong_code: '配对码不匹配，请重新核对。',
    limit: '已达到客户端数量上限。',
    busy: '存在活动连接或待核实记录，请检查设备和任务。',
    conflict: '配置已变化，请核对新状态后重试。',
    invalid_alias: '别名无效、与 ID 冲突或无法保存。',
    storage: '状态目录不可用，请检查存储。',
    drain_first: '请先排空服务。',
    running: '服务已启动或正在等待网络。'
};

function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = String(text);
    return e;
}
function button(title, handler, primary) {
    var b = el('button', 'cbi-button ' + (primary ? 'cbi-button-action' : 'cbi-button-neutral'), title);
    b.type = 'button';
    b.onclick = handler;
    return b;
}
// A modal owns one attachment. Serialize actions with polls. Never retry an
// ambiguous write or carry a draft across a change of writer.
function serialConsole(host, row, refresh) {
    var box = el('div', 'labdock-terminal'), head = el('div', 'labdock-line');
    var info = el('strong'), note = el('span'), alert = el('p', 'labdock-warning');
    var live = el('pre', '', ''), past = el('details'), label = el('summary'), history = el('pre');
    var tools = el('div', 'labdock-line'), form = el('div', 'labdock-line');
    var command = el('input', 'cbi-input-text'), ending = el('select', 'cbi-input-select');
    var session = row.console && row.console.session;
    var state, token, seq, timer, closed = false, pending = null, work = Promise.resolve();
    var decoder = new TextDecoder();
    var toggle = button('申请输入', function() {
        act(state.can_write ? 'release' : state.requested ? 'cancel' : 'request');
    }, true);
    var yes = button('同意交接', function() { act('accept'); });
    var no = button('拒绝', function() { act('deny'); });
    var replay = button('回放 16 KiB', function() { act('replay'); });
    var send = button('发送', submit, true);
    var interrupt = button('Ctrl+C', function() { act('write', '\x03'); });
    function controls() {
        var online = !!state && !closed, writer = online && state.can_write;
        toggle.disabled = !online || pending !== null;
        toggle.textContent = writer ? '释放输入' : online && state.requested ? '取消申请' : '申请输入';
        yes.hidden = no.hidden = !writer || !state.request_id;
        yes.disabled = no.disabled = pending !== null;
        replay.disabled = !online;
        command.disabled = ending.disabled = !writer;
        send.disabled = interrupt.disabled = !writer || pending !== null;
        if (!online) return;
        info.textContent = writer ? '交互中' : state.requested ? '等待交接' : '监听中';
        note.textContent = '输入端 ' + (state.writer || '空闲') + ' · 旁观 ' + state.observers +
            (state.requester ? ' · ' + state.requester + ' 申请输入' : '');
    }
    function submit() {
        if (send.disabled) return;
        var text = command.value + ending.value;
        if (!text || new TextEncoder().encode(text).length > 1024) {
            alert.textContent = '每次发送 1 至 1024 字节，含行尾。';
            return;
        }
        command.value = '';
        act('write', text);
    }
    function bytes(encoded) { return Uint8Array.from(atob(encoded), function(c) { return c.charCodeAt(0); }); }
    function plain(text) { return text.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '').replace(/[\x00-\x08\x0b-\x1f\x7f]/g, ''); }
    function end(message) {
        clearTimeout(timer);
        closed = true;
        window.removeEventListener('pagehide', detach);
        info.textContent = '已断开';
        note.textContent = '';
        alert.textContent = message + (pending !== null ? ' 发送结果未知，请核实后再操作。' : '');
        controls();
    }
    function act(action, text) {
        if (closed) return;
        clearTimeout(timer);
        var captured = state || {};
        if (action === 'write') { pending = 'queued'; controls(); }
        work = work.then(function() {
            if (closed) return;
            var input = token ? { token:token, seq:seq, session:captured.session, epoch:captured.epoch,
                request_id:captured.request_id, text:text } :
                { id:row.id, binding:row.binding, instance:host.instance, session:session, baudrate:Number(baud.value) };
            input.action = action;
            if (action === 'write') pending = seq;
            return consoleCall(JSON.stringify(input)).then(function(r) {
                if (!r.ok || !r.state) {
                    end(r.error === 'busy' ? errors.busy : '会话已失效或输出中断，请重新核对设备。');
                    return;
                }
                if (state && state.epoch !== r.state.epoch) command.value = '';
                state = r.state;
                token = r.token || token;
                seq = r.seq;
                if (r.data) {
                    var follow = live.scrollHeight - live.clientHeight - live.scrollTop < 24;
                    live.textContent = (live.textContent + plain(decoder.decode(bytes(r.data), {stream:true}))).slice(-65536);
                    if (follow) live.scrollTop = live.scrollHeight;
                }
                (r.events || []).forEach(function(e) {
                    if (e.event === 'history') {
                        var data = bytes(e.data);
                        history.textContent = plain(new TextDecoder().decode(data)) || '暂无输出';
                        label.textContent = '历史输出 · ' + data.length + ' B' + (e.truncated ? ' · 仅最近 16 KiB' : '');
                        past.hidden = false;
                        past.open = true;
                        history.scrollTop = history.scrollHeight;
                    }
                    if (e.event === 'denied') {
                        if (pending === e.id) pending = null;
                        alert.textContent = '操作被拒绝，请核对输入权和设备状态。';
                    }
                    if (e.event === 'ack' && pending === e.id) { pending = null; alert.textContent = ''; }
                });
                controls();
                clearTimeout(timer);
                timer = setTimeout(function() {
                    if (!box.isConnected || !box.getClientRects().length) detach();
                    else act('poll');
                }, pending !== null ? 120 : 600);
            });
        }).catch(function() { end('连接中断，未自动重试。'); });
    }
    function detach() {
        clearTimeout(timer);
        closed = true;
        window.removeEventListener('pagehide', detach);
        return work.then(function() {
            clearTimeout(timer);
            if (!token) return;
            var id = token;
            token = null;
            if (typeof pending === 'number')
                ui.addNotification(null, el('p', '', '发送结果未知，请核实后再操作。'));
            return consoleCall(JSON.stringify({token:id,session:state.session,seq:seq,action:'close'}));
        }).catch(function() {}).then(refresh);
    }
    var baud = el('select', 'cbi-input-select');
    [9600,19200,38400,57600,115200,230400,460800,921600].forEach(function(n) { baud.append(new Option(n,n)); });
    baud.value = '115200';
    baud.setAttribute('aria-label', '波特率');
    var open = button('打开并监听', function() {
        open.disabled = baud.disabled = true;
        act('monitor');
    }, true);
    head.append(el('strong', '', row.alias || row.name || row.id), info, note);
    if (!session) head.append(baud, open, el('small', '', '首次打开可能使设备复位。'));
    live.setAttribute('aria-label', '实时输出');
    past.append(label, history);
    past.hidden = true;
    command.placeholder = '输入命令，按 Enter 发送';
    command.autocomplete = 'off';
    command.spellcheck = false;
    command.onkeydown = function(e) {
        if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); submit(); }
    };
    ending.setAttribute('aria-label', '行尾');
    ending.append(new Option('CR', '\r'), new Option('LF', '\n'), new Option('CRLF', '\r\n'), new Option('无行尾', ''));
    tools.append(toggle, yes, no, replay, button('清屏', function() { live.textContent = ''; }));
    form.append(command, ending, send, interrupt);
    var close = button('断开并关闭', function() { close.disabled = true; detach().then(function() { ui.hideModal(); }); });
    box.append(head, tools, past, live, form, alert, el('small', '', '仅发送到设备串口。设备回显对参与者可见。'), close);
    ui.showModal('串口控制台', [box]);
    window.addEventListener('pagehide', detach);
    controls();
    if (session) act('watch');
}

function time(value) {
    return value ? new Date(value * 1000).toLocaleString() : '—';
}
function metric(label, value) {
    var item = el('span', 'labdock-metric', label + ' ');
    item.append(el('strong', '', value));
    return item;
}
function table(columns) {
    var grid = el('table', 'table cbi-section-table labdock-table');
    var row = grid.createTHead().insertRow();
    row.className = 'tr cbi-section-table-titles';
    columns.forEach(function(title) {
        var th = el('th', 'th', title);
        th.scope = 'col';
        row.append(th);
    });
    return grid;
}
function cell(row, cls, value) {
    var td = el('td', 'td ' + cls, value);
    row.append(td);
    return td;
}
function stateLabel(text, online) {
    return el('span', 'labdock-state' + (online ? ' labdock-online' : ''), text);
}
function facts(pairs) {
    var dl = el('dl', 'labdock-facts');
    pairs.forEach(function(pair) {
        dl.append(el('dt', '', pair[0]), el('dd', '', pair[1] == null ? '—' : pair[1]));
    });
    return dl;
}
function editor(title, children, submit) {
    var controls = el('div', 'right');
    controls.append(button('取消', function() { ui.hideModal(); }), document.createTextNode(' '),
        button('确认', function() { ui.hideModal(); submit(); }, true));
    ui.showModal(title, children.concat([controls]));
}

return view.extend({
    handleSave: null,
    handleSaveApply: null,
    handleReset: null,
    render: function() {
        var root = el('div', 'labdock-host');
        var header = el('div', 'labdock-line labdock-header'), tabs = el('ul', 'tabs');
        var status = el('span'), warning = el('p', 'labdock-warning'), body = el('div');
        var search = el('input', 'cbi-input-text'), summary = el('div', 'labdock-summary');
        var toolbar = el('div', 'labdock-line');
        var writable = L.hasViewPermission() === true;
        var current, stale = true, pending = null, saving = false, tab = 0, updated = '';
        var draft = null, opened = null, filters = ['', '', '', '', ''];
        root.append(el('style', '', [
            '.labdock-terminal{max-width:100%;overflow-wrap:anywhere}',
            '.labdock-terminal .labdock-line{display:flex;flex-wrap:wrap;gap:6px 10px;align-items:center;margin-bottom:8px}',
            '.labdock-terminal [hidden]{display:none!important}',
            '.labdock-terminal .labdock-line input{flex:1 1 14em;min-width:0}',
            '.labdock-terminal pre{background:#171c23;color:#c8ecd9;white-space:pre-wrap;overflow-wrap:anywhere;overflow:auto;padding:10px;margin:8px 0;font:13px/1.5 monospace;height:clamp(9em,32vh,26em)}',
            '.labdock-terminal details pre{height:10em;color:#ccd4ec}.labdock-terminal summary{cursor:pointer}',
            '.labdock-terminal .labdock-warning{color:var(--error-color-high,#c55c25)}',
            '.labdock-terminal>small{display:block;margin:0 0 10px}',
            '.labdock-host .labdock-devices .th:last-child,.labdock-host .labdock-devices .labdock-buttons{width:12em}',
            '.labdock-host{overflow-wrap:anywhere}',
            '.labdock-host .labdock-line[hidden],.labdock-host [hidden],.labdock-host .labdock-warning:empty{display:none}',
            '.labdock-host .tabs{margin-bottom:12px}',
            '.labdock-host .tabs a:focus-visible{outline:2px solid currentColor;outline-offset:-2px}',
            '.labdock-host .labdock-line,.labdock-host .labdock-summary{display:flex;align-items:center;flex-wrap:wrap;gap:6px 12px}',
            '.labdock-host .labdock-line{margin:0 0 10px}',
            '.labdock-host h2,.labdock-host .labdock-summary{margin:0 auto 0 0}',
            '.labdock-host .labdock-metric{white-space:nowrap;border-left:1px solid var(--border-color-medium);padding-left:12px}',
            '.labdock-host .labdock-state::before{content:"";display:inline-block;background:currentColor;width:7px;height:7px;border-radius:50%;margin:0 6px 1px 0}',
            '.labdock-host .labdock-online::before{background:#42a66a}',
            '.labdock-host .labdock-sub,.labdock-host dt{color:inherit;opacity:.84}',
            '.labdock-host .labdock-sub{display:block;font-size:.92em}',
            '.labdock-host .labdock-warning{color:var(--error-color-high,#c55c25);font-weight:600}',
            '.labdock-host .labdock-facts{display:grid;grid-template-columns:6em minmax(0,1fr);gap:6px 12px;margin:10px 0 14px}',
            '.labdock-host .labdock-facts dd{margin:0;white-space:pre-wrap}',
            '.labdock-host .labdock-id{font-family:monospace;user-select:all}',
            '.labdock-host .labdock-table{width:100%;border-collapse:collapse;margin:0 0 10px;table-layout:fixed}',
            '.labdock-host .labdock-table .td,.labdock-host .labdock-table .th{padding:8px;text-align:left;vertical-align:middle}',
            '.labdock-host .labdock-table .th:first-child{width:32%}',
            '.labdock-host .labdock-table .th:last-child,.labdock-host .labdock-table .labdock-buttons{text-align:center;width:106px}',
            '.labdock-host .labdock-table .labdock-publish,.labdock-host .labdock-devices .th:nth-last-child(2){text-align:center;width:64px}',
            '.labdock-host .labdock-table .labdock-publish input{margin:0;vertical-align:middle}',
            '.labdock-host .labdock-table .labdock-buttons .cbi-button{display:inline-block;white-space:nowrap}',
            '.labdock-host .labdock-clients .th:last-child,.labdock-host .labdock-clients .labdock-buttons{width:12em}',
            '.labdock-host .labdock-client-actions{display:flex;justify-content:center;align-items:center;gap:6px}',
            '.labdock-host .labdock-client-actions .cbi-button{margin:0;padding-inline:10px}',
            '.labdock-host .labdock-change{justify-content:flex-end}.labdock-host .labdock-change small{margin-right:auto}',
            '.labdock-host .labdock-item{border-top:1px solid var(--border-color-medium);padding:7px 8px}',
            '.labdock-host .labdock-item time{display:inline-block;min-width:13em}',
            '.labdock-host .labdock-table .labdock-group{border-left:3px solid var(--primary-color-high,#3986aa)}',
            '.labdock-host input[type=search]{height:30px;box-sizing:border-box;width:230px}',
            '.labdock-host .labdock-table .labdock-traffic{font-variant-numeric:tabular-nums}',
            '@media(max-width:740px){',
            '.labdock-host .labdock-table,.labdock-host .labdock-table tbody{display:block}',
            '.labdock-host .labdock-table thead{display:none}',
            '.labdock-host .labdock-table .tr{display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:center;gap:5px 10px;margin:0;padding:9px 2px;border-top:1px solid var(--border-color-medium)}',
            '.labdock-host .labdock-table .td{display:block;border:0;padding:0;width:auto;text-align:left;overflow:visible}',
            '.labdock-host .labdock-table .labdock-name,.labdock-host .labdock-table .labdock-detail{grid-column:1/-1}',
            '.labdock-host .labdock-table .labdock-buttons{text-align:right}',
            '.labdock-host .labdock-table .labdock-publish::before{content:"发布 ";vertical-align:middle}',
            '.labdock-host .labdock-summary{gap:5px 8px}.labdock-host .labdock-metric{padding-left:8px}',
            '.labdock-host .labdock-table .labdock-traffic::before{content:"收 / 发 (B)  "}',
            '.labdock-host .labdock-table .labdock-owner::before{content:"控制端  "}',
            '.labdock-host .labdock-clients .labdock-buttons{grid-column:2;grid-row:2/4;width:auto}',
            '.labdock-host .labdock-clients .labdock-client-actions{justify-content:flex-end}',
            '.labdock-host .labdock-clients .labdock-address,.labdock-host .labdock-clients .labdock-pair-state{grid-column:1}',
            '.labdock-host .labdock-devices .labdock-publish{grid-area:2/2;text-align:right}',
            '.labdock-host .labdock-devices .labdock-buttons{grid-column:2;grid-row:3/5;align-self:end}',
            '.labdock-host .labdock-devices .labdock-owner,.labdock-host .labdock-devices .labdock-traffic{grid-column:1}',
            '.labdock-host .labdock-status .labdock-sub{display:inline;margin-left:7px}',
            '.labdock-host .labdock-table .labdock-group .tr{padding-left:6px}',
            '.labdock-host .labdock-line input[type=search]{max-width:100%;flex:auto}',
            '}',
            '@media(max-width:480px){',
            '.labdock-host .labdock-header h2{font-size:18px;line-height:24px}',
            '.labdock-host .labdock-header{gap:4px 8px}.labdock-host .labdock-header span{font-size:12px}',
            '.labdock-host .labdock-header button{padding:0 8px}',
            '}'
        ].join('\n')));
        header.append(el('h2', '', 'LabDock'), status, button('刷新', refresh));
        search.type = 'search';
        search.oninput = function() { filters[tab] = search.value; draw(); };
        var pages = ['概览', '设备', '任务', '日志'];
        if (writable) pages.push('客户端');
        pages.forEach(function(name, index) {
            var item = el('li'), link = el('a', '', name);
            link.href = '#';
            link.setAttribute('role', 'button');
            link.onclick = function(ev) {
                ev.preventDefault();
                tab = index;
                search.value = filters[tab];
                if (tab === 4) refresh();
                draw();
            };
            link.onkeydown = function(ev) {
                if (ev.key === ' ') { ev.preventDefault(); link.click(); }
            };
            item.append(link);
            tabs.append(item);
        });
        toolbar.append(summary, search);
        root.append(tabs, header, toolbar, warning, body);

        function refresh() {
            if (pending) return pending;
            if (saving) return Promise.resolve();
            pending = statusCall().then(function(s) {
                if (!writable || !s.running || tab !== 4) return s;
                return clientsCall().then(function(result) {
                    if (result.ok && result.revision === s.revision) s.clients = result.clients;
                    return s;
                });
            }).then(function(s) {
                if (!s.ok || typeof s.running !== 'boolean' ||
                    (s.running && (!s.revision || !Array.isArray(s.interfaces) || !Array.isArray(s.tasks)))) throw Error();
                if (draft && (current.revision !== s.revision || current.mode !== s.mode ||
                    (s.mode === 'auto' && (current.interfaces.length !== s.interfaces.length ||
                        current.interfaces.some(function(r, i) { return r.id !== s.interfaces[i].id; }))))) {
                    draft = null;
                    warning.textContent = errors.conflict;
                }
                current = s;
                stale = false;
                updated = new Date().toLocaleTimeString();
            }).catch(function() { stale = true; }).then(function() {
                pending = null;
                draw();
            });
            return pending;
        }
        function apply(name, args) {
            if (!writable || stale || saving) return;
            saving = true;
            warning.textContent = '';
            draw();
            // Finish any older read before submitting and fetching the new revision.
            Promise.resolve(pending).then(function() {
                if (stale) throw Error('读取失败，请刷新后重试。');
                return mutations[name].apply(null, args);
            }).then(function(result) {
                if (!result.ok) throw Error(errors[result.error] || '操作失败，请核对服务状态和权限。');
                draft = null;
            }).catch(function(err) {
                warning.textContent = err.message || '请求失败，请核对状态。';
            }).then(function() {
                saving = false;
                refresh();
            });
        }
        function confirmAction(name, text) {
            var revision = current.revision;
            return button(actions[name], function() {
                editor(actions[name], [el('p', '', text)], function() {
                    apply(name, name === 'start' ? [] : [revision]);
                });
            }, true);
        }
        function matches(values) {
            return values.join(' ').toLowerCase().includes(filters[tab].trim().toLowerCase());
        }
        function overview(s, canEdit, busy) {
            var card = el('section');
            card.append(facts([
                ['连接地址', s.endpoint], ['实例', s.instance], ['活动接口', busy],
                ['管理权限', writable ? '读写' : '只读']
            ]));
            var transport = s.serial_transport;
            if (transport) {
                card.append(el('h4', '', '远程串口桥接'), facts([
                    ['QUIC 设置', transport.available ? (transport.enabled ? '已启用' : '已关闭') : '不可用'],
                    ['UDP 监听', transport.listening ? '端口 ' + transport.port : '未监听'],
                    ['活动连接', 'TCP ' + transport.tcp + ' · QUIC ' + transport.quic]
                ]));
                if (transport.error) card.append(el('p', 'labdock-warning', errors[transport.error] || 'UDP 不可用。'));
                if (writable && transport.available) {
                    function toggle(title, enabled) {
                        var control = button(title, function() {
                            apply('serial_transport', [s.revision, enabled]);
                        });
                        control.disabled = !canEdit || s.draining || !!busy || !!s.pending ||
                            !!transport.tcp || !!transport.quic;
                        card.append(control);
                    }
                    toggle(transport.enabled ? '关闭 QUIC' : '启用 QUIC', !transport.enabled);
                    if (transport.enabled && !transport.listening) toggle('重试 UDP 监听', true);
                    card.append(el('p', '', '仅影响新建的串口桥接。配对和设备列表仍使用 TCP。请单独核对 UDP 访问权限。'));
                }
            }
            card.append(el('p', '', s.draining ? '已停止接收新操作。等待现有连接退出并核实遗留记录。' :
                '关闭页面不会停止服务。排空后需停止并重新启动才能恢复接入。'));
            if (canEdit && !s.draining) card.append(confirmAction('drain', '将拒绝新操作，现有连接可继续完成。'));
            if (canEdit && s.draining && !busy && !s.pending)
                card.append(confirmAction('stop', '停止此实例。已保存的发布设置和别名将保留。'));
            body.append(card);
        }
        function devices(s, canEdit) {
            var groups = new Map(), enabled = new Set(), bar = el('div', 'labdock-line');
            s.interfaces.forEach(function(row) {
                var key = row.group_id || row.id;
                if (!groups.has(key)) groups.set(key, []);
                groups.get(key).push(row);
                if (row.published) enabled.add(key);
            });
            var grid = table(['设备 / 接口 ID', '状态', '控制端', '收 / 发 (B)', '发布', '操作']);
            grid.classList.add('labdock-devices');
            groups.forEach(function(rows, key) {
                if (!rows.some(function(r) { return matches([r.id, r.alias, r.board, r.name, r.controller]); })) return;
                var group = grid.createTBody(), check = el('input');
                if (rows.length > 1) group.className = 'labdock-group';
                check.type = 'checkbox';
                check.checked = (draft || enabled).has(key);
                check.disabled = !canEdit;
                check.setAttribute('aria-label', '发布 ' + key);
                check.onchange = function() {
                    if (!draft) draft = new Set(enabled);
                    if (check.checked) draft.add(key); else draft.delete(key);
                    if (Array.from(groups.keys()).every(function(k) { return draft.has(k) === enabled.has(k); }))
                        draft = null;
                    draw();
                };
                rows.forEach(function(r, i) {
                    var row = group.insertRow(), traffic = r.traffic || {};
                    row.className = 'tr';
                    var name = cell(row, 'labdock-name');
                    name.append(el('strong', '', r.alias || r.name || r.kind || '接口'),
                        el('span', 'labdock-id labdock-sub', r.id));
                    if (rows.length > 1) name.title = '设备组 ' + key;
                    var state = cell(row, 'labdock-status');
                    state.append(stateLabel(r.state === 'online' ? '在线' : '离线', r.state === 'online'));
                    var operation = {serial:'串口占用', debug:'调试中', upload:'上传中', flash:'烧录中'}[r.operation];
                    if (r.operation || (r.state === 'online' && !r.pending && r.published))
                        state.append(el('span', 'labdock-sub', operation || r.operation || '空闲'));
                    if (r.pending && !r.operation) state.append(el('span', 'labdock-warning', '待核实 · 暂不可用'));
                    else if (!r.published) state.append(el('span', 'labdock-sub', '已暂停发布'));
                    var owner = cell(row, 'labdock-owner', r.controller || '—');
                    if (r.session_state) owner.append(el('span', 'labdock-sub', r.session_state === 'connected' ? '已连接' : r.session_state));
                    if (r.discovery_state && r.discovery_state !== 'fresh')
                        state.append(el('span', 'labdock-sub', r.discovery_state === 'missing' ? '未发现' : r.discovery_state));
                    cell(row, 'labdock-traffic', (traffic.rx_bytes || 0) + ' / ' + (traffic.tx_bytes || 0));
                    if (i === 0) {
                        var publish = cell(row, 'labdock-publish');
                        publish.rowSpan = rows.length;
                        publish.append(check);
                        if (check.checked !== enabled.has(key))
                            publish.append(el('small', 'labdock-sub', check.checked ? '待发布' : '待暂停'));
                    }
                    var controls = cell(row, 'labdock-buttons cbi-section-actions');
                    if (!writable) { controls.append('—'); return; }
                    var edit = button('编辑别名', function() {
                        var input = el('input', 'cbi-input-text');
                        input.value = r.alias || '';
                        input.maxLength = 80;
                        editor('编辑别名', [el('p', '', r.id), input, el('p', '', '留空将清除别名。')], function() {
                            apply('alias', [s.revision, r.id, input.value.trim()]);
                        });
                    });
                    edit.className = 'cbi-button cbi-button-edit';
                    edit.disabled = !canEdit || !!draft;
                    var buttons = el('div', 'labdock-client-actions');
                    if (r.binding && r.published !== false && !r.pending && (!r.operation || r.console)) {
                        var terminal = button('控制台', function() { serialConsole(s, r, refresh); });
                        terminal.disabled = stale || saving || s.draining || !!draft;
                        buttons.append(terminal);
                    }
                    buttons.append(edit);
                    controls.append(buttons);
                });
            });
            if (grid.tBodies.length) body.append(grid);
            else body.append(el('p', '', '没有匹配的设备'));
            bar.classList.add('labdock-change');
            bar.append(el('small', 'labdock-sub', s.mode === 'auto'
                ? 'USB 串口接入即发布，远端占用时才打开。取消勾选可暂停。'
                : '按设备组发布，仅限已批准的设备。发布不会授予烧录或调试权限。'));
            body.append(bar);
            if (draft) {
                bar.append(button('放弃修改', function() { draft = null; draw(); }));
                if (canEdit) bar.append(button('预览变更', function() {
                    var ids = Array.from(draft), changes = [];
                    groups.forEach(function(_, key) {
                        if (enabled.has(key) !== draft.has(key))
                            changes.push(el('p', '', (draft.has(key) ? '发布 ' : '暂停 ') + key));
                    });
                    if (!changes.length) { draft = null; draw(); return; }
                    var selection = s.mode === 'auto' ? { known: Array.from(groups.keys()), enabled: ids } : ids;
                    editor('确认发布范围', changes, function() { apply('publish', [s.revision, JSON.stringify(selection)]); });
                }, true));
            }
        }
        function clients(s, canEdit) {
            if (!Array.isArray(s.clients)) {
                body.append(el('p', '', '正在读取配对信息，请稍候或刷新。'));
                return;
            }
            var grid = table(['客户端', '地址', '配对状态', '操作']);
            grid.classList.add('labdock-clients');
            var list = grid.createTBody();
            body.append(el('p', '', '在新电脑上运行 labdock pair ' + s.endpoint + '，两分钟内核对地址和配对码。配对后可使用设备和管理服务。'));
            s.clients.forEach(function(c) {
                var state = c.code ? '待配对' : '已配对';
                if (!matches([c.name, c.ip, c.id, state])) return;
                var row = list.insertRow();
                row.className = 'tr';
                cell(row, 'labdock-name', c.name).title = c.id;
                cell(row, 'labdock-address', c.ip);
                cell(row, 'labdock-pair-state', c.code ? c.code + ' · ' + c.seconds + ' 秒' : state);
                var actionsCell = cell(row, 'labdock-buttons');
                if (!canEdit) return;
                var buttons = el('div', 'labdock-client-actions');
                actionsCell.append(buttons);
                function change(title, action) {
                    return button(title, function() {
                        var details = [el('p', '', c.name + ' · ' + c.ip), el('p', '', c.id)];
                        if (c.code) details.push(el('strong', '', '核对配对码 ' + c.code));
                        else details.push(el('p', '', '撤销会断开此客户端的现有连接。再次使用时需要重新配对。'));
                        editor(title, details, function() {
                            apply('client', [s.revision, action, c.id, c.code || '']);
                        });
                    }, action === 'approve');
                }
                if (c.code) buttons.append(change('批准配对', 'approve'), change('拒绝', 'reject'));
                else buttons.append(change('撤销', 'revoke'));
            });
            if (list.children.length) body.append(grid);
            else body.append(el('p', '', '暂无匹配的客户端或配对请求'));
        }
        function tasks(s) {
            if (s.pending) body.append(el('p', 'labdock-warning', '待核实记录 ' + s.pending + ' 条，请在主机核实结果，避免重复提交。'));
            var grid = table(['任务 ID', '接口', '状态', '创建时间', '操作']);
            s.tasks.concat(s.history || []).forEach(function(t) {
                var status = {succeeded:'已完成', failed:'失败', running:'执行中', uploading:'上传中', interrupted:'中断'}[t.state] || t.state;
                var source = t.archived ? '历史' : '当前';
                if (!matches([t.id, t.interface, t.state, t.target, status, source])) return;
                var group = grid.createTBody(), row = group.insertRow();
                row.className = 'tr';
                cell(row, 'labdock-name labdock-id', t.id);
                cell(row, '', t.interface);
                cell(row, '', t.archived ? '历史 · ' + status : status);
                cell(row, '', time(t.created));
                cell(row, 'labdock-buttons').append(button(opened === t.id ? '收起' : '详情', function() {
                    opened = opened === t.id ? null : t.id;
                    draw();
                }));
                if (opened !== t.id) return;
                var detail = cell(group.insertRow(), 'labdock-detail');
                detail.parentNode.className = 'tr';
                detail.colSpan = 5;
                detail.append(facts([
                    ['来源', t.archived ? '历史回执' : '当前实例'], ['目标', t.target], ['字节数', t.bytes], ['结束', time(t.finished)],
                    ['写入', t.programmed === true ? '已写入' : t.programmed === false ? '内容已匹配' : '未确认'],
                    ['校验', t.verification], ['启动', '任务未确认启动'], ['结果', t.message]
                ]));
            });
            body.append(grid.tBodies.length ? grid : el('p', '', '暂无匹配的任务'));
        }
        function draw() {
            var s = current, canEdit = writable && !stale && !saving;
            status.textContent = saving ? '正在提交…' : (stale ? '读取失败，已禁用操作 · ' : '') + (updated ? '上次更新 ' + updated : '暂无数据');
            status.className = stale ? 'labdock-warning' : '';
            body.replaceChildren();
            summary.replaceChildren();
            tabs.hidden = !s || !s.running;
            toolbar.hidden = tabs.hidden;
            search.hidden = !tab || tabs.hidden;
            search.placeholder = ['', '搜索设备、别名或控制端', '搜索任务、接口或状态', '筛选事件', '搜索客户端、地址或状态'][tab];
            search.setAttribute('aria-label', search.placeholder);
            Array.from(tabs.children).forEach(function(b, i) {
                b.classList.toggle('active', tab === i);
                b.firstChild.setAttribute('aria-pressed', String(tab === i));
            });
            if (!s) return;
            if (!s.running) {
                body.append(el('p', '', '未连接本机服务，请检查服务及监听地址。'));
                if (canEdit) body.append(confirmAction('start', '使用已保存的配置启动服务。'));
                return;
            }
            var busy = s.interfaces.filter(function(r) { return r.operation; }).length;
            summary.append(stateLabel(s.draining ? '排空中' : '运行中', !s.draining),
                metric('在线', s.interfaces.filter(function(r) { return r.state === 'online'; }).length + ' / ' + s.interfaces.length),
                metric('已发布', s.interfaces.filter(function(r) { return r.published; }).length),
                metric('待核实', s.pending));
            if (tab === 0) overview(s, canEdit, busy);
            if (tab === 1) devices(s, canEdit && !busy && !s.draining);
            if (tab === 2) tasks(s);
            if (tab === 4) clients(s, canEdit && !s.draining);
            if (tab === 3) {
                (s.events || []).forEach(function(e) {
                    var text = time(e.time) + '  ' + (actions[e.action] || e.action);
                    if (!matches([text])) return;
                    var line = el('div', 'labdock-item');
                    line.append(el('time', '', time(e.time)), actions[e.action] || e.action);
                    body.append(line);
                });
                if (!body.children.length) body.append(el('p', '', '暂无匹配的管理事件'));
            }
        }
        // LuCI may call refresh synchronously inside poll.add() on a late view load.
        var first = refresh();
        poll.add(refresh, 5);
        return first.then(function() { return root; });
    }
});
