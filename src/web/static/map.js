'use strict';
// North-up and offline: no map provider is contacted.
let mapData = null, mapZoom = null, mapPan = [0, 0], mapPicked = '', mapShown = '';
let mapReference = null;
const MAP_SIZE = 600;
let mapWidth = MAP_SIZE;

function kilometres(from, to) {
  const rad = Math.PI / 180, a = from[0] * rad, b = to[0] * rad, d = ((to[1] - from[1] + 540) % 360 - 180) * rad;
  const h = Math.sin((b - a) / 2) ** 2 + Math.cos(a) * Math.cos(b) * Math.sin(d / 2) ** 2;
  return 6371 * 2 * Math.asin(Math.sqrt(Math.min(1, h)));
}
const distance = km => km < 1 ? Math.round(km * 1000) + ' m' : (km < 10 ? km.toFixed(1) : Math.round(km)) + ' km';
function project(centre, point) {
  const across = (point[1] - centre[1] + 540) % 360 - 180;
  return [across * 111.32 * Math.cos(centre[0] * Math.PI / 180), (centre[0] - point[0]) * 110.57];
}
function niceScale(km) {
  const base = 10 ** Math.floor(Math.log10(km));
  return [1, 1.5, 2, 3, 5, 7, 10].map(n => n * base).find(n => n >= km);
}
function mapCentre() {
  if (mapData.centre) return mapData.centre;
  const mid = values => { const sorted = [...values].sort((a, b) => a - b); return sorted[Math.floor(sorted.length / 2)]; };
  return mapData.nodes.length ? [mid(mapData.nodes.map(n => n.lat)), mid(mapData.nodes.map(n => n.lon))] : null;
}
function age(seconds) {
  if (seconds === null) return 'Last heard unknown';
  if (seconds < 3600) return `Heard ${Math.round(seconds / 60)} min ago`;
  return seconds < 86400 ? `Heard ${Math.round(seconds / 3600)} h ago` : `Heard ${Math.round(seconds / 86400)} d ago`;
}
const kindOf = type => ({1: 'Person', 2: 'Repeater', 3: 'Room', 4: 'Sensor'})[type] || 'Other';
// Shape carries the type and fill carries freshness, so neither relies on color.
function symbol(type, x, y, stale) {
  const look = 'mark ring' + (stale ? ' stale' : '');
  if (type === 2) return svg('path', {d: `M${x} ${y - 8}l8 14h-16z`, class: look});
  if (type === 1) return svg('circle', {cx: x, cy: y, r: 6, class: look});
  return svg('rect', {x: x - 6, y: y - 6, width: 12, height: 12, class: look});
}
function drawMap() {
  const plot = $('map-plot'), centre = mapCentre();
  mapWidth = window.matchMedia('(min-width:900px)').matches ? 1100 : MAP_SIZE;
  plot.setAttribute('viewBox', `0 0 ${mapWidth} ${MAP_SIZE}`);
  if (!centre) { plot.replaceChildren(); $('map-detail').textContent = 'No nodes have shared a location yet.'; return; }
  const places = mapData.nodes.map(node => ({node, at: project(centre, [node.lat, node.lon])}));
  const spans = places.map(p => Math.hypot(...p.at)).sort((a, b) => a - b);
  // Fit most nodes; one distant or mistaken position should not flatten the rest.
  const fit = niceScale(Math.max(0.5, spans[Math.floor((spans.length - 1) * 0.6)] || 5) * 1.1);
  const radius = mapZoom || fit, scale = (MAP_SIZE / 2 - 24) / radius;
  const px = at => [mapWidth / 2 + at[0] * scale + mapPan[0], MAP_SIZE / 2 + at[1] * scale + mapPan[1]];
  const origin = px([0, 0]), parts = [];
  for (const share of [1 / 4, 1 / 2, 3 / 4, 1]) {
    parts.push(svg('circle', {cx: origin[0], cy: origin[1], r: radius * share * scale, class: 'grid'}));
    parts.push(svg('text', {x: origin[0] + 4, y: origin[1] - radius * share * scale + 12}, distance(radius * share)));
  }
  if (mapData.centre) parts.push(svg('path', {d: `M${origin[0] - 8} ${origin[1]}h16M${origin[0]} ${origin[1] - 8}v16`, class: 'you'}),
    svg('text', {x: origin[0] + 10, y: origin[1] + 16}, 'You'));
  parts.push(svg('text', {x: mapWidth / 2, y: 14, 'text-anchor': 'middle', class: 'strong'}, 'N'));
  const labels = [];
  let hidden = 0;
  for (const {node, at} of places) {
    const [x, y] = px(at);
    if (x < -10 || y < -10 || x > mapWidth + 10 || y > MAP_SIZE + 10) { hidden++; continue; }
    const group = svg('g', {tabindex: 0, role: 'button', 'aria-label': node.name + ', ' + kindOf(node.type), class: 'place' + (node.key === mapPicked ? ' picked' : '')});
    group.append(svg('circle', {cx: x, cy: y, r: 14, class: 'hit'}), symbol(node.type, x, y, node.stale));
    if (node.key === mapPicked || !labels.some(l => Math.abs(l[0] - x) < 110 && Math.abs(l[1] - y) < 16)) {
      labels.push([x, y]);
      const right = x > mapWidth - 120;
      group.append(svg('text', {x: x + (right ? -18 : 18), y: y + 4, 'text-anchor': right ? 'end' : 'start'}, node.name.length > 20 ? node.name.slice(0, 19) + '…' : node.name));
    }
    const pick = () => { mapPicked = node.key; drawMap(); };
    group.onclick = pick;
    group.onkeydown = event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); pick(); $('map-plot').querySelector('.picked')?.focus(); } };
    parts.push(group);
  }
  plot.replaceChildren(...parts);
  const picked = mapData.nodes.find(node => node.key === mapPicked);
  $('map-detail').textContent = picked ? [picked.name, kindOf(picked.type), mapData.centre ? distance(kilometres(mapData.centre, [picked.lat, picked.lon])) + ' away' : '',
    picked.rssi === null ? '' : Math.round(picked.rssi) + ' dBm', age(picked.age)].filter(Boolean).join(' · ')
    : `${mapData.nodes.length} of ${mapData.total} nodes share a location` + (hidden ? ` · ${hidden} outside this view` : '');
  $('map-detail').dataset.radius = radius;
}
function zoomMap(factor) {
  const now = Number($('map-detail').dataset.radius) || 10, next = Math.min(20000, Math.max(0.1, now * factor));
  mapPan = mapPan.map(value => value * now / next);
  mapZoom = next;
  drawMap();
}
function buildMap() {
  const bar = element('div', 'bar');
  for (const [label, name, action] of [['+', 'Zoom in', () => zoomMap(0.5)], ['−', 'Zoom out', () => zoomMap(2)], ['Fit', 'Fit nodes', () => { mapZoom = null; mapPan = [0, 0]; drawMap(); }]]) {
    const button = element('button', 'plain', label);
    button.type = 'button'; button.setAttribute('aria-label', name); button.onclick = action;
    bar.append(button);
  }
  const plot = svg('svg', {viewBox: `0 0 ${MAP_SIZE} ${MAP_SIZE}`, id: 'map-plot', 'aria-label': 'Node map, north up'});
  let drag = null;
  plot.onpointerdown = event => { drag = {at: [event.clientX, event.clientY], pan: mapPan, moved: false}; };
  plot.onpointermove = event => {
    if (!drag || !event.buttons) { drag = null; return; }
    const ratio = mapWidth / plot.getBoundingClientRect().width, dx = (event.clientX - drag.at[0]) * ratio, dy = (event.clientY - drag.at[1]) * ratio;
    if (!drag.moved && Math.hypot(dx, dy) < 5) return;
    if (!drag.moved) plot.setPointerCapture(event.pointerId);
    drag.moved = true;
    mapPan = [drag.pan[0] + dx, drag.pan[1] + dy];
    drawMap();
  };
  plot.onpointerup = () => { drag = null; };
  plot.addEventListener('wheel', event => { event.preventDefault(); zoomMap(event.deltaY > 0 ? 1.25 : 0.8); }, {passive: false});
  const detail = element('p'); detail.id = 'map-detail'; detail.setAttribute('role', 'status');
  const form = element('form', 'inline'), input = element('input'), button = element('button', '', 'Set map reference');
  input.placeholder = 'Latitude, longitude (blank clears)'; input.maxLength = 50; input.setAttribute('aria-label', 'Map reference coordinates');
  form.append(input, button);
  form.onsubmit = event => {
    event.preventDefault();
    const text = input.value.trim(), point = text.split(',').map(part => part.trim());
    if (text && (point.length !== 2 || point.some(part => !part || !Number.isFinite(Number(part))) ||
        Math.abs(Number(point[0])) > 90 || Math.abs(Number(point[1])) > 180)) {
      $('notice').textContent = 'Enter a latitude and longitude separated by a comma.';
      return;
    }
    mapReference = text ? point.map(Number) : null;
    mapPan = [0,0]; mapZoom = null; mapShown = ''; $('notice').textContent = '';
    loadMap().catch(error => { $('notice').textContent = error.message; });
  };
  const source = element('p', 'empty'); source.id = 'map-source';
  $('content').replaceChildren(bar, plot, detail, source, form);
}
async function loadMap() {
  const data = await api('/api/map');
  if (mapReference) { data.centre = mapReference; data.source = 'Browser reference'; }
  if (view !== 'map') return;
  const key = JSON.stringify([data.centre, data.source, data.total, data.nodes.map(n => ({...n, age: n.age === null ? null : Math.floor(n.age / 60)}))]);
  if (key === mapShown && $('map-plot')) return;
  mapShown = key;
  mapData = data;
  if (!$('map-plot')) buildMap();
  $('map-source').textContent = data.centre ? data.source : 'Set a map reference to see distances.';
  drawMap();
}

window.addEventListener('resize', () => { if (view === 'map' && mapData && $('map-plot')) drawMap(); });
