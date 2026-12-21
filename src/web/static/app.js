'use strict';
const $ = id => document.getElementById(id);
const drafts = {};
let state = null, selected = '', view = 'chat', busy = false, request = 0, pending = 0, shown = '', shownChat = '', shownChats = '';

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;  // Mesh text is untrusted.
  return node;
}
async function api(path, body) {
  const options = body ? {method: 'POST', headers: {'Content-Type': 'application/json', 'X-Termtastic-Web': '1'}, body: JSON.stringify(body)} : {};
  const response = await fetch(path, options);
  const result = await response.json();
  if (!response.ok) throw new Error(result.error || 'Request failed');
  return result;
}
const time = seconds => seconds ? new Date(seconds * 1000).toLocaleString([], {dateStyle: 'short', timeStyle: 'short'}) : '';
const current = () => state && state.chats.find(chat => chat.id === selected);

function drawChats() {
  const key = JSON.stringify([state.chats, selected, view]);
  if (key === shownChats) return;
  shownChats = key;
  const list = $('chats'), focused = document.activeElement && document.activeElement.dataset.chat;
  list.replaceChildren(...state.chats.map(chat => {
    const button = element('button');
    button.type = 'button';
    button.dataset.chat = chat.id;
    button.setAttribute('aria-current', String(view === 'chat' && chat.id === selected));
    const symbol = {public:'◎', private:'▣', hashtag:'#', dm:'@'}[chat.type] || '';
    const label = chat.type === 'hashtag' ? chat.name.replace(/^#+/, '') : chat.name;
    button.append(element('strong', '', (symbol ? symbol + ' ' : '') + label));
    if (chat.unread) button.append(element('span', 'unread', String(chat.unread)));
    button.append(element('small', '', chat.preview || (chat.kind === 'dm' ? 'Direct message' : 'Channel')));
    button.onclick = () => open(chat.id);
    return button;
  }));
  const again = focused && [...list.children].find(button => button.dataset.chat === focused);
  if (again) again.focus();
}
function drawMessages() {
  const key = JSON.stringify(state.history);
  if (key === shown && selected === shownChat) return;
  const box = $('content');
  const bottom = selected !== shownChat || box.scrollHeight - box.scrollTop - box.clientHeight < 60;
  shown = key; shownChat = selected;
  box.replaceChildren(...state.history.map(message => {
    const bubble = element('div', message.outgoing ? 'message out' : 'message');
    const bad = ['failed', 'unconfirmed', 'interrupted'].includes(message.status);
    const line = element('p', 'message-line');
    line.append(element('span', 'message-text', message.text));
    const reply = element('button', 'reply');
    reply.setAttribute('aria-label', 'Reply to ' + message.sender); reply.title = 'Reply';
    const icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    icon.setAttribute('viewBox', '0 0 20 20'); icon.setAttribute('aria-hidden', 'true');
    const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    path.setAttribute('d', 'M8 4 2 9l6 5V10c5 0 7 2 9 6 0-7-3-10-9-10Z');
    icon.append(path); reply.append(icon);
    reply.type = 'button';
    reply.onclick = async () => {
      const chat = selected, draft = $('text').value;
      try {
        const result = await api('/api/reply', {chat, message: message.id, draft});
        if (selected === chat && view === 'chat' && $('text').value === draft) {
          $('text').value = result.text; drafts[chat] = result.text;
          drawCount(); $('text').focus();
        }
      } catch (error) { $('notice').textContent = error.message; }
    };
    line.append(document.createTextNode(' '), reply);
    const meta = element('div', 'message-meta');
    const author = element(message.outgoing ? 'strong' : 'button', 'message-author', message.sender);
    if (!message.outgoing) {
      author.type = 'button'; author.title = 'Open private message';
      author.setAttribute('aria-label','Private message ' + message.sender);
      author.onclick = () => openSenderDM(message.id);
    }
    const hops = message.hops == null ? '' : ' · ' + message.hops + ' hops';
    meta.append(author, element('span', 'message-stamp', time(message.timestamp) + hops));
    const labels = {
      accepted: 'Accepted by radio', sending: 'Sending…', repeated: 'Repeat heard',
      delivered: 'Recipient acknowledged', unconfirmed: 'No recipient acknowledgement',
      "unconfirmed-direct": "No acknowledgement via saved path", "unconfirmed-flood": "No acknowledgement via flood",
      "retry-unconfirmed": "Retry unacknowledged", retried: 'Route reset and retried', 'mesh-ack': 'Mesh acknowledgement', failed: 'Send failed',
    };
    if (message.outgoing && message.status) {
      meta.append(element('span', bad ? 'bad' : 'message-stamp', labels[message.status] || message.status));
    }
    if (message.retryable) {
      const retry = element('button', 'plain', 'Reset path and retry');
      retry.type = 'button';
      retry.onclick = async () => {
        if (!confirm('Reset the saved route and send this direct message again?')) return;
        retry.disabled = true;
        try { await api('/api/retry', {chat: selected, message: message.id}); await refresh(); }
        catch (error) { $('notice').textContent = error.message; }
        finally { retry.disabled = false; }
      };
      meta.append(retry);
    }
    bubble.append(meta, line);
    return bubble;
  }));
  if (!state.history.length) box.append(element('p', 'empty', 'No messages yet.'));
  if (bottom) box.scrollTop = box.scrollHeight;
}
function drawCount() {
  const chat = current();
  if (!chat) return;
  const left = state.limit - (chat.kind === 'channel' ? state.prefix : 0) - new TextEncoder().encode($('text').value).length;
  $('count').textContent = String(left);
  $('count').className = left < 0 ? 'over' : '';
  $('send').disabled = busy || !state.online || left < 0 || !$('text').value.trim();
}
function draw() {
  $('name').textContent = state.name;
  $('radio').textContent = state.online ? state.radio : (state.error || state.radio);
  $('radio').className = state.online ? '' : 'off';
  drawChats();
  for (const button of document.querySelectorAll('#views button[data-view]')) button.setAttribute('aria-pressed', String(button.dataset.view === (view === 'repeater' ? 'nodes' : view)));
  $('leave-channel').hidden = view !== 'chat' || current()?.kind !== 'channel';
  if (view !== 'chat') return;
  const chat = current();
  $('compose').hidden = !chat;
  if (chat) { $('title').textContent = chat.name; $('title').title = chat.kind === 'dm' ? 'Private message · ' + chat.id : ''; drawMessages(); drawCount(); }
  else { $('title').textContent = selected ? 'Conversation removed' : 'Choose a conversation'; $('content').replaceChildren(element('p','empty','Select a conversation or add a channel to get started.')); }
}
async function refresh() {
  const mine = ++request;
  pending++;
  try {
    const next = await api('/api/state?chat=' + encodeURIComponent(selected));
    if (mine !== request) return;
    state = next;
    draw();
    const chat = current();
    if (chat && chat.unread && view === 'chat' && !document.hidden && document.hasFocus())
      await api('/api/read', {chat: chat.id});
  } catch (error) {
    if (mine !== request) return;
    $('radio').textContent = 'Disconnected · is Termtastic MC open?';
    $('radio').className = 'off';
    $('send').disabled = true;
    if (state) state.online = false;
  } finally { pending--; }
}
function leaveView() {
  if (typeof closeEmoji === "function") closeEmoji();
  drafts[selected] = $('text').value;
  $('notice').textContent = '';
  $('leave-channel').hidden = true;
  shownChat = '';
  $('content').replaceChildren();
  document.body.classList.add('open');
}
function open(id) {
  leaveView();
  selected = id; view = 'chat';
  $('text').value = drafts[id] || '';
  refresh();
}
async function loadNodes() {
  const {nodes, radio} = await api('/api/nodes');
  if (view !== 'nodes') return;
  if (!$('node-list')) {
    const search = element('input'), list = element('div');
    search.id = 'node-search'; search.placeholder = 'Search nodes'; search.setAttribute('aria-label', 'Search nodes');
    list.id = 'node-list';
    const sort = element('select'); sort.id='node-sort'; sort.setAttribute('aria-label','Sort nodes');
    for (const [value,label] of [['heard','Last heard'],['name','Name']]) { const option=element('option','',label); option.value=value; sort.append(option); }
    sort.onchange=()=>loadNodes().catch(error=>{$('notice').textContent=error.message;});
    const repeaters = element('button', 'plain', 'Repeaters'); repeaters.type = 'button';
    repeaters.id = 'node-repeaters'; repeaters.setAttribute('aria-pressed', 'false');
    repeaters.onclick = () => {
      repeaters.setAttribute('aria-pressed', String(repeaters.getAttribute('aria-pressed') !== 'true'));
      filterNodes();
    };
    const bar=element('div','bar'); bar.append(search,sort,repeaters);
    const radioStatus = element('p', 'empty'); radioStatus.id = 'node-radio';
    search.oninput = () => filterNodes();
    $('content').replaceChildren(bar, radioStatus, list);
  }
  $('node-radio').textContent = radio
    ? `${radio.frequency_mhz} MHz · BW ${radio.bandwidth_khz} kHz · SF${radio.spreading_factor} · CR 4/${radio.coding_rate}`
    : 'Radio parameters unavailable';
  const sort=$('node-sort').value;
  nodes.sort((a,b)=>Number(!!b.saved_password)-Number(!!a.saved_password) ||
    (sort==='type' ? (a.adv_type||0)-(b.adv_type||0) || (a.name||'').localeCompare(b.name||'') : sort==='name' ? (a.name||'').localeCompare(b.name||'') : (b.map_heard_at||0)-(a.map_heard_at||0)));

  const key = JSON.stringify([nodes,sort]);
  if (key === $('node-list').dataset.key) return;
  $('node-list').dataset.key = key;
  $('node-list').replaceChildren(...nodes.map(node => {
    const button = element('button', 'node');
    button.type = 'button'; button.dataset.type=String(node.adv_type||0); button.dataset.key=node.public_key;
    const kind = {2: 'Repeater', 3: 'Room', 4: 'Sensor'}[node.adv_type] || '';
    const signal = node.map_rssi != null ? Math.round(node.map_rssi) + ' dBm' : '';
    const snr = node.map_snr != null ? node.map_snr + ' dB SNR' : '';
    button.append(element('strong', '', node.name || node.public_key.slice(0, 8)), element('small', '', [kind, signal, snr].filter(Boolean).join(' · ')),
      element('small', '', node.map_heard_at ? 'Heard ' + time(node.map_heard_at) : node.public_key.slice(0, 16)));
    button.disabled = node.adv_type === 2;
    button.onclick = async () => {
      try { open((await api('/api/dm', {key: node.public_key})).chat); }
      catch (error) { $('notice').textContent = error.message; }
    };
    return button;
  }));
  if (!nodes.length) $('node-list').append(element('p', 'empty', 'No nodes heard yet.'));
  filterNodes();
}
function filterNodes() {
  const wanted = $('node-search').value.trim().toLowerCase();
  const repeaters = $('node-repeaters').getAttribute('aria-pressed') === 'true';
  for (const row of $('node-list').querySelectorAll('.node')) {
    row.hidden = (repeaters && row.dataset.type !== '2') ||
      !(row.textContent + ' ' + row.dataset.key).toLowerCase().includes(wanted);
  }
}
$('back').onclick = () => document.body.classList.remove('open');
$('text').oninput = drawCount;
$('text').onkeydown = event => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); $('compose').requestSubmit(); }
};
$('compose').onsubmit = async event => {
  event.preventDefault();
  if ($('send').disabled) return;
  const chat = selected, text = $('text').value;
  busy = true; $('notice').textContent = ''; drawCount();
  try {
    await api('/api/send', {chat, text});
    if (drafts[chat] === text) drafts[chat] = '';
    if (selected === chat && $('text').value === text) $('text').value = '';
  } catch (error) { $('notice').textContent = error.message; }
  busy = false;
  refresh();
};
document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); });
