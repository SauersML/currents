// The film of one take of the hare and the mole.
//
//   node film.mjs TAKE OUT.mp4        the whole film
//   node film.mjs TAKE OUT.png 12.5   one picture, that many seconds into it
//
// TAKE holds what the two computers wrote down: left.jsonl and right.jsonl (every message each player sent and got, with
// its time, and when the right computer was switched off and on) and game (the game's own file, on the left computer).
// Each screen is drawn only from what that computer got, at the time it got it. `game` serves for one thing: how far the
// two clocks are apart.
import { createCanvas, GlobalFonts } from '@napi-rs/canvas'
import { spawn } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { once } from 'node:events'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

GlobalFonts.registerFromPath(join(dirname(fileURLToPath(import.meta.url)), 'Nunito.ttf'), 'Nunito')
const [TAKE, OUT, AT] = process.argv.slice(2)
const FPS = 30, U = 50, SW = 860, SH = 640, GROUND = 325
const read = name => readFileSync(join(TAKE, name), 'utf8').trim().split('\n').map(l => JSON.parse(l))
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x))
const ease = x => { x = clamp(x); return x * x * (3 - 2 * x) }
const mix = (a, b, k) => a + (b - a) * k

// ---------------------------------------------------------------- what each side knows, and when

function side(name, shift) {
  const s = { views: [], own: [], heard: [], wire: [], power: [] }
  const mate = name === 'hare' ? 'mole' : 'hare', words = new RegExp(`^The ${mate} says: (".*")$`, 'gm'), open = new Map()
  for (const line of read(name === 'hare' ? 'left.jsonl' : 'right.jsonl')) {
    const t = line.t - shift, m = line.sent ?? line.got
    if (line.off || line.on) s.power.push({ t, on: !!line.on })
    if (!m) continue
    s.wire.push({ t, out: !!line.sent })
    if (line.sent?.method === 'tools/call') {
      open.set(m.id, t)
      if (m.params.name === 'say') s.own.push({ t, text: m.params.arguments.text })
    }
    const v = line.got?.result?.structuredContent
    if (v) s.views.push({ t, asked: open.get(m.id) ?? t, v })
    if (line.got?.method === 'push/event') {
      const text = m.params.payload.content.map(b => b.text).join('\n')
      for (const [, said] of text.matchAll(words)) {
        const what = JSON.parse(said)
        if (!s.heard.some(h => h.text === what && t - h.t < 15)) s.heard.push({ t, text: what })
      }
    }
  }
  return s
}

// The right computer's clock against the left one's: when the game wrote down a move, half way between question and answer.
function apart() {
  const moves = read('game').slice(1).filter(m => m.who === 'mole' && 'seen' in m).map(m => m.t)
  const lines = read('right.jsonl'), sent = new Map(), mids = []
  for (const { t, sent: q, got: a } of lines) {
    if (q?.method === 'tools/call' && q.params.name !== 'look') sent.set(q.id, t)
    if (a && !a.method && sent.has(a.id) && a.result?.structuredContent && !a.result.isError) mids.push((t + sent.get(a.id)) / 2)
  }
  const d = mids.map((m, i) => m - moves[i]).sort((a, b) => a - b)
  return d[d.length >> 1]
}

const SHIFT = apart(), HARE = side('hare', 0), MOLE = side('mole', SHIFT)
const OPENING = 7.2, ZOOM = 2.2, START = MOLE.views[0].t - OPENING, WON = HARE.views.find(v => v.v.won).t
const BACK = Math.max(HARE.own.at(-1).t, MOLE.own.at(-1).t) - START + 3, LENGTH = BACK + ZOOM + 3.2
const latest = (list, t) => { let last = null; for (const e of list) { if (e.t > t) break; last = e } return last }
const first = (s, test) => s.views.find(v => test(v.v))?.t ?? Infinity
const has = (v, kind) => v.sees.find(x => x.is === kind)

// Its way: from stop to stop, a jump over one patch as a jump.
for (const s of [HARE, MOLE]) {
  s.steps = []
  for (let i = 1; i < s.views.length; i++) {
    const [a, b] = [s.views[i - 1].v, s.views[i].v]
    if (a.x !== b.x) s.steps.push({ t: s.views[i].t, from: a.x, to: b.x, over: b.last?.did.startsWith('jump') ? { left: 28, middle: 30, right: 32 }[has(b, 'patches')?.jumped] : null })
  }
}
const lasts = st => st.over ? 2.1 : clamp(Math.abs(st.to - st.from) / 6, 0.6, 1.5)
const FLOOR = x => 190 + 80 * ease((x - 18.7) / 1.3) * ease((24.3 - x) / 1.3) // the tunnel's floor, with a basin in it
function place(s, t) {
  const st = latest(s.steps, t)
  if (!st) return { x: s.views[0].v.x, y: 0, going: 0 }
  const k = clamp((t - st.t) / lasts(st))
  if (st.over) { // firm ground, firm ground, and one long leap
    const stops = [st.from, ...[28, 30, 32].filter(x => x !== st.over), st.to], n = stops.length - 1, i = Math.min(n - 1, Math.floor(k * n)), f = k * n - i
    const far = Math.abs(stops[i + 1] - stops[i])
    return { x: mix(stops[i], stops[i + 1], f), y: Math.sin(Math.PI * clamp(f)) * (far > 2.4 && stops[i] < st.over && stops[i + 1] > st.over ? 2.1 : 0.8), going: k < 1 ? 1 : 0 }
  }
  return { x: mix(st.from, st.to, k), y: 0, going: k < 1 ? Math.sign(st.to - st.from) : 0, way: k * Math.abs(st.to - st.from) }
}
function camera(s, t) {
  let sum = 0
  for (let i = -8; i <= 8; i++) sum += place(s, t + i * 0.09).x
  return Math.max(6.6, sum / 17 + 2.2) - (t > WON ? 1.4 * ease((t - WON) / 1.6) : 0)
}

// ---------------------------------------------------------------- drawing

const PAINT = { red: '#d9483b', blue: '#3b78d9', yellow: '#e8b923' }
const noise = n => { const v = Math.sin(n * 127.1) * 43758.5453; return v - Math.floor(v) }
const X = x => x * U
function blob(c, x, y, rx, ry, fill, turn = 0) { c.fillStyle = fill; c.beginPath(); c.ellipse(x, y, rx, ry, turn, 0, 7); c.fill() }
function line(c, pts, width, colour) {
  c.strokeStyle = colour; c.lineWidth = width; c.lineCap = c.lineJoin = 'round'; c.beginPath()
  pts.forEach(([x, y], i) => i ? c.lineTo(x, y) : c.moveTo(x, y)); c.stroke()
}
function box(c, x, y, w, h, r, fill) { c.fillStyle = fill; c.beginPath(); c.roundRect(x, y, w, h, r); c.fill() }

function hare(c, x, y, t, going, waits, glad, turned) {
  const hop = going ? Math.abs(Math.sin(t * 9)) : glad ? Math.abs(Math.sin(t * 6)) * 0.5 : 0
  c.save(); c.translate(X(x), -y * U - hop * 26); if (going < 0 || turned) c.scale(-1, 1)
  const down = ease(waits / 1.2), breath = Math.sin(t * (2.2 - down)) * (1.2 + down), ear = going ? -0.5 - hop * 0.35 : down ? -1.15 * down : 0.06 * Math.sin(t * 1.3) + (noise(Math.floor(t * 1.5)) > 0.8 ? 0.12 : 0)
  if (!going && !y) blob(c, 0, 2, 40, 6, 'rgba(20,40,10,.25)')
  blob(c, -37, -26, 11, 11, '#fbf6ee')
  blob(c, -14, going ? -20 : -12, 19, going ? 8 : 12, '#a87a50', going ? 0.5 - hop : 0)
  blob(c, -8, -31 + 7 * down, 33 + 4 * down, 25 - 5 * down + breath, '#bb8c60')
  blob(c, 6, -22 + 5 * down, 18, 15 - 4 * down, '#ecd7ba')
  blob(c, 22, going ? -9 : -7, 12, 6, '#a87a50', going ? -0.6 + hop : 0)
  c.translate(9 * down, 33 * down) // the head sinks onto the paws
  for (const [dx, tone, more] of [[14, '#a87a50', -0.16], [23, '#bb8c60', 0.05]]) {
    c.save(); c.translate(dx, -68); c.rotate(ear + more); blob(c, 0, -26, 8, 29, tone); blob(c, 1, -25, 4, 21, '#e8b9a5'); c.restore()
  }
  blob(c, 22, -56, 20, 18, '#bb8c60'); blob(c, 33, -50, 11, 9, '#ecd7ba'); blob(c, 42, -54, 4, 3.2, '#c4665c')
  if (noise(Math.floor(t * 4)) > 0.94 - 0.35 * down) line(c, [[22, -60], [31, -60]], 2.5, '#2a1c12')
  else { blob(c, 27, -61, 4, 5, '#2a1c12'); blob(c, 28.4, -63, 1.4, 1.6, '#fff') }
  c.restore()
}

function mole(c, x, y, t, going, glad) {
  const step = going ? Math.sin(t * 13) : 0
  c.save(); c.translate(X(x), y - (glad ? Math.abs(Math.sin(t * 6 + 1)) * 13 : Math.abs(step) * 4)); if (going < 0) c.scale(-1, 1)
  blob(c, 0, 2, 38, 5, 'rgba(0,0,0,.3)')
  line(c, [[-34, -14], [-48, -20 + step * 3]], 5, '#e0a3a0')
  blob(c, -4, -25, 36, 25 + Math.sin(t * 2.2), '#5b5566'); blob(c, 17, -30, 22, 20, '#5b5566'); blob(c, 2, -15, 25, 13, '#746d80')
  blob(c, 38, -27, 9, 7, '#eba9a6'); blob(c, 44, -29, 4, 3.4, '#c86f70')
  blob(c, 17 + step * 7, -5, 12, 7, '#eba9a6', 0.2); blob(c, -18 - step * 7, -3, 10, 5.5, '#d8918f')
  blob(c, 23, -38, 2.6, 2.6, '#17141c')
  c.fillStyle = '#e8b923'; c.beginPath(); c.arc(14, -44, 15, Math.PI * 0.98, Math.PI * 2.02); c.fill(); box(c, -3, -46, 35, 5, 2, '#c99a12')
  blob(c, 29, -50, 5, 5, '#fffbe0')
  c.restore()
}

function sky(c, cam, half) {
  const g = c.createLinearGradient(0, -GROUND, 0, 0)
  g.addColorStop(0, '#7fc4ea'); g.addColorStop(1, '#dff3f2'); c.fillStyle = '#7fc4ea'; c.fillRect(X(cam - half), -900, X(2 * half), 900 - GROUND + 1); c.fillStyle = g; c.fillRect(X(cam - half), -GROUND, X(2 * half), GROUND)
  blob(c, X(cam + half * 0.63), -262, 32, 32, '#fff3b8')
  for (let i = 0; i < 13; i++) for (const [dx, dy, r] of [[0, 0, 24], [26, 6, 20], [-26, 7, 18], [6, -12, 18]]) // clouds, far away
    blob(c, X(i * 7 + cam * 0.75 - 8) + dx, -255 + noise(i) * 70 + dy, r * 1.3, r * 0.8, 'rgba(255,255,255,.75)')
  for (let i = -3; i < 12; i++) blob(c, X(i * 5.5 + cam * 0.45), 10, 190, 74 + 34 * noise(i + 5), i % 2 ? '#a9d3a0' : '#b9dcae')
}

function above(c, v, s, t, own, cam = camera(s, t), half = 10) { // the hare's half; S is the side whose memory counts, OWN whether its changes are seen as they happen
  const since = f => own ? t - first(s, f) : 9
  sky(c, cam, half)
  // the tree
  if (cam + half > 33) {
    line(c, [[X(40.6), 4], [X(40.7), -170]], 46, '#7a5535'); line(c, [[X(40.7), -120], [X(39.6), -200]], 18, '#7a5535'); line(c, [[X(40.7), -130], [X(42), -205]], 18, '#7a5535')
    for (const [dx, dy, r] of [[-2, -215, 78], [0, -262, 92], [2, -218, 82], [0.4, -190, 70]]) blob(c, X(40.6 + dx) + 3 * Math.sin(t + dx), dy, r, r * 0.8, '#4f9a4a')
    for (const [dx, dy, r] of [[-1.6, -238, 48], [0.8, -282, 54], [2.2, -240, 40]]) blob(c, X(40.6 + dx) + 3 * Math.sin(t + dx), dy, r, r * 0.75, '#66b35c')
  }
  const wheels = has(v, 'wheels'), patches = has(v, 'patches'), gate = has(v, 'gate'), stone = has(v, 'stone')
  if (gate) {
    const x = X(gate.x), k = ease(since(w => has(w, 'gate')?.open) / 1.1) * (gate.open ? 1 : 0)
    for (let i = 1; i < 4; i++) line(c, [[x, -34 * i], [x + 34, -34 * i - 9]], 7, '#8f6a45') // the fence runs off behind
    c.save(); c.translate(x, 0); c.transform(mix(1, 0.16, k), mix(0, -0.1, k), 0, 1, 0, 0)
    for (let i = 0; i < 4; i++) box(c, -78 + i * 20, -124, 17, 124, 3, i % 2 ? '#a27a50' : '#b1875a')
    box(c, -80, -106, 82, 10, 2, '#7d5a38'); box(c, -80, -34, 82, 10, 2, '#7d5a38'); c.restore()
    box(c, x - 6, -306, 12, 308, 4, '#6d4d2f'); box(c, x - 92, -136, 12, 138, 4, '#6d4d2f')
    if (gate.flag) {
      const wave = i => Math.sin(t * 3.5 - i * 0.9) * 3 * i / 2
      c.fillStyle = PAINT[gate.flag]; c.beginPath(); c.moveTo(x + 6, -304)
      for (let i = 1; i < 6; i++) c.lineTo(x + 6 + i * 14, -302 + wave(i) + i * 1.5)
      for (let i = 5; i > 0; i--) c.lineTo(x + 6 + i * 14, -256 + wave(i) - i * 1.5)
      c.lineTo(x + 6, -254); c.fill()
    }
  }
  if (wheels) wheels.x.forEach((wx, i) => {
    const mine = wheels.turned === ['left', 'middle', 'right'][i], k = mine ? ease(since(w => has(w, 'wheels')?.turned) / 1.4) : 0
    box(c, X(wx) - 5, -34, 10, 38, 2, '#6f7780'); box(c, X(wx) - 13, -8, 26, 10, 3, '#59616a')
    c.save(); c.translate(X(wx), -50); c.rotate(k * 7)
    c.strokeStyle = mine && k ? '#c8553d' : '#9c4a3b'; c.lineWidth = 7; c.beginPath(); c.arc(0, 0, 19, 0, 7); c.stroke()
    for (let j = 0; j < 3; j++) { const a = j * Math.PI / 3; line(c, [[-17 * Math.cos(a), -17 * Math.sin(a)], [17 * Math.cos(a), 17 * Math.sin(a)]], 4, '#9c4a3b') }
    blob(c, 0, 0, 5, 5, '#59616a'); c.restore()
  })
  // the meadow
  c.fillStyle = '#6fae55'; c.fillRect(X(cam - half), -3, X(2 * half), 14)
  for (let i = Math.floor((cam - half) * 4); i < (cam + half) * 4; i++) {
    const gx = X(i / 4 + noise(i) * 0.2), h = 7 + noise(i + 9) * 9, sway = Math.sin(t * 1.7 + i) * 1.5
    line(c, [[gx, 0], [gx + sway, -h]], 3, noise(i + 3) > 0.5 ? '#5d9c47' : '#7fbd62')
    if (noise(i * 3.3) > 0.94) { line(c, [[gx, 0], [gx, -17]], 2, '#5d9c47'); blob(c, gx, -19, 4.5, 4.5, noise(i) > 0.5 ? '#fff' : '#f3c5dd') }
  }
  if (patches) patches.x.forEach(px => {
    blob(c, X(px), 2, 36, 12, '#4c8f3e')
    for (let j = -4; j < 5; j++) line(c, [[X(px) + j * 7, 0], [X(px) + j * 9 + Math.sin(t * 1.7 + j) * 2, -17 - 7 * noise(j + px)]], 4, j % 2 ? '#3f7f35' : '#59a349')
  })
  if (stone) box(c, X(stone.x) - 44, -8 + (v.won ? 6 * ease((t - WON) / 0.5) : 0), 88, 14, 7, '#a7abb0')
}

function below(c, v, s, t, own, cam = camera(s, t), half = 10) { // the mole's half
  const since = f => own ? t - first(s, f) : 9, top = 62, floor = 190
  c.fillStyle = '#5d4330'; c.fillRect(X(cam - half), 11, X(2 * half), 900)
  for (let i = Math.floor((cam - half) * 3); i < (cam + half) * 3; i++) blob(c, X(i / 3 + noise(i)), 20 + noise(i + 2) * 290, 4 + 7 * noise(i + 4), 3 + 5 * noise(i + 6), noise(i + 8) > 0.5 ? '#6d5140' : '#4d3626')
  c.fillStyle = '#6fae55'; c.fillRect(X(cam - half), -3, X(2 * half), 14)
  c.fillStyle = '#2f2119'; c.beginPath()
  const from = Math.max(0.2, cam - half), to = Math.min(41.6, cam + half)
  c.moveTo(X(from), floor)
  for (let x = from; x < to; x += 0.25) c.lineTo(X(x), top + 5 * Math.sin(x * 1.9) + 4 * Math.sin(x * 4.3))
  for (let x = to; x > from; x -= 0.25) c.lineTo(X(x), FLOOR(x) + 3 * Math.sin(x * 2.3))
  c.fill()
  if (cam + half > 33) for (const [dx, dy, w] of [[-3.4, 62, 9], [-1.8, 92, 11], [-0.4, 58, 8], [1.4, 100, 12], [3, 66, 9]]) line(c, [[X(40.6), 6], [X(40.6 + dx * 0.6), dy * 0.55], [X(40.6 + dx), dy]], w, '#8a6442')
  const ropes = has(v, 'ropes'), water = has(v, 'water'), roof = has(v, 'roof'), stone = has(v, 'stone')
  if (ropes) ropes.x.forEach((rx, i) => {
    const colour = ropes.colours?.[i], mine = colour && ropes.pulled === colour, k = mine ? ease(since(w => has(w, 'ropes')?.pulled) / 0.6) : 0, len = 40 + 26 * k
    line(c, [[X(rx), top - 14], [X(rx) + Math.sin(t * 1.4 + i) * 2, top + len]], 5, '#c9b28a')
    if (colour) { box(c, X(rx) - 15 + Math.sin(t * 1.4 + i) * 2, top + len - 3, 30, 13, 6, PAINT[colour]) }
  })
  if (water) {
    const k = water.dry ? ease(since(w => has(w, 'water')?.dry) / 2.2) : 0, y = mix(floor - 6, floor + 84, k), [a, b] = water.x
    const pours = water.pours ?? (k < 0.35 ? s.pipe : null)
    if (water.pours) s.pipe = water.pours
    water.pipes.forEach((px, i) => {
      box(c, X(px) - 13, top - 26, 26, 38, 3, '#7b858e'); box(c, X(px) - 17, top + 6, 34, 9, 3, '#97a1aa')
      if (pours === ['left', 'middle', 'right'][i]) for (let j = -2; j < 3; j++) line(c, [[X(px) + j * 4, top + 14], [X(px) + j * 4.6 + Math.sin(t * 20 + j) * 1.5, y + 3]], 5, j % 2 ? '#8fd0f2' : '#5cb2e6')
    })
    if (k < 1) {
      c.save(); c.globalAlpha = 0.9; c.beginPath(); c.moveTo(X(a - 0.6), floor - 20) // only inside the basin
      for (let x = a - 0.6; x <= b + 0.6; x += 0.1) c.lineTo(X(x), FLOOR(x) + 3 * Math.sin(x * 2.3))
      c.lineTo(X(b + 0.6), floor - 20); c.clip(); c.fillStyle = '#3f97cf'; c.beginPath(); c.moveTo(X(a - 1), floor + 99)
      for (let x = a - 1; x <= b + 1; x += 0.2) c.lineTo(X(x), y + Math.sin(x * 4 + t * 3) * 3)
      c.lineTo(X(b + 1), floor + 99); c.fill(); c.restore()
    }
  }
  if (roof) roof.x.forEach((rx, i) => {
    const thin = roof.thin === ['left', 'middle', 'right'][i]
    if (thin) {
      c.fillStyle = '#2f2119'; c.beginPath(); c.moveTo(X(rx) - 48, top + 8); c.quadraticCurveTo(X(rx), -34, X(rx) + 48, top + 8); c.fill()
      const g = c.createLinearGradient(0, 12, 0, 120); g.addColorStop(0, 'rgba(235,250,190,.55)'); g.addColorStop(1, 'rgba(235,250,190,0)')
      c.fillStyle = g; c.beginPath(); c.moveTo(X(rx) - 8, 14); c.lineTo(X(rx) + 8, 14); c.lineTo(X(rx) + 34, 150); c.lineTo(X(rx) - 34, 150); c.fill()
      for (let j = 0; j < 9; j++) { const f = (t * 0.8 + noise(j)) % 1; blob(c, X(rx) + (noise(j + 3) - 0.5) * 40, 20 + f * f * 165, 3, 3, '#a47c58') }
    }
    for (let j = -1; j < 2; j++) line(c, [[X(rx) + j * 15, thin ? 16 : top - 8], [X(rx) + j * 17 + Math.sin(t + j) * 2, (thin ? 40 : top + 20) + 8 * noise(j + rx)]], 4, '#a98862')
  })
  if (stone) box(c, X(stone.x) - 44, floor - 6 + (v.won ? 6 * ease((t - WON) / 0.5) : 0), 88, 14, 7, '#a7abb0')
  return floor
}

function wrap(c, text, width) {
  const lines = ['']
  for (const w of text.split(' ')) { const l = lines.at(-1); if (l && c.measureText(l + ' ' + w).width > width) lines.push(w); else lines[lines.length - 1] = l ? l + ' ' + w : w }
  return lines
}
function bubble(c, text, x, y, up, age, left, fill, lean = 0) { // LEAN: how far it hangs to the right of that // its tail points to (x, y); UP: it stands above that
  const k = ease(age / 0.22) * ease(left / 0.25)
  if (k <= 0) return
  c.save(); c.globalAlpha = k; c.font = '700 29px Nunito'
  const lines = wrap(c, text, 430), w = Math.max(...lines.map(l => c.measureText(l).width)) + 44, h = lines.length * 36 + 26
  const bx = clamp(lean ? (lean > 0 ? x - lean : x + 10 - w) : x - w / 2, 16, SW - w - 16), by = up ? y - 24 - h : y + 15
  c.translate(x, y); c.scale(0.85 + 0.15 * k, 0.85 + 0.15 * k); c.translate(-x, -y)
  box(c, bx, by, w, h, 20, fill)
  const tx = clamp(x, bx + 34, bx + w - 34)
  c.beginPath(); c.moveTo(tx - 13, up ? by + h - 1 : by + 1); c.lineTo(x, y); c.lineTo(tx + 13, up ? by + h - 1 : by + 1); c.fill()
  c.fillStyle = '#231f26'; c.textBaseline = 'middle'
  lines.forEach((l, i) => c.fillText(l, bx + 22, by + 32 + i * 36)); c.restore()
}
const speech = (list, t) => { // the last thing said, and how long it stays
  const e = latest(list, t); if (!e) return null
  const next = list[list.indexOf(e) + 1]?.t ?? Infinity, end = Math.min(next, e.t + 1.6 + e.text.length * 0.055)
  return t < end ? { text: e.text, age: t - e.t, left: end - t } : null
}

// The end, from the moment both stones sink: the ground opens, the mole climbs out and sits down with the hare.
function ending(g, t, both) {
  const k = t - WON, hx = 34.3, open = ease((k - 0.5) / 0.9), climb = ease((k - 1.5) / 1.1), glad = k > 3.4
  g.fillStyle = '#2f2119'; g.beginPath(); g.moveTo(X(hx) - 46 * open, -4); g.lineTo(X(hx) + 46 * open, -4); g.lineTo(X(hx) + 62 * open, 78); g.lineTo(X(hx) - 62 * open, 78); g.fill()
  const l = g.createLinearGradient(0, 0, 0, 190); l.addColorStop(0, `rgba(255,246,190,${0.6 * open})`); l.addColorStop(1, 'rgba(255,246,190,0)')
  g.fillStyle = l; g.beginPath(); g.moveTo(X(hx) - 40, 0); g.lineTo(X(hx) + 40, 0); g.lineTo(X(hx) + 85, 190); g.lineTo(X(hx) - 85, 190); g.fill()
  const mx = k < 2.6 ? mix(38, hx, ease((k - 0.4) / 1.1)) : mix(hx, 35.9, ease((k - 2.6) / 0.7))
  const going = k > 0.4 && k < 1.5 ? -1 : k < 3.3 && k > 1.5 ? 1 : 0
  if (both !== 'hare') { lamp(g, mx, mix(190, 0, climb)); mole(g, mx, mix(190, 0, climb), t, going, glad) }
  if (both !== 'mole') hare(g, 38, 0, t, 0, 0, glad, k > 1.4)
}
function lamp(g, x, y) {
  if (y < 60) return
  g.save(); g.translate(X(x) + 62, y - 48); g.scale(2.3, 1); const l = g.createRadialGradient(0, 0, 4, 0, 0, 92)
  l.addColorStop(0, 'rgba(255,226,150,.45)'); l.addColorStop(1, 'rgba(255,226,150,0)'); g.fillStyle = l; g.fillRect(-92, -92, 184, 184); g.restore()
}
// When the mole sleeps, as the hare hears it: [from, to], or none.
const NAPS = []
for (const { t, v } of HARE.views) {
  if (v.mate.here && !v.mate.awake) { if (!NAPS.length || NAPS.at(-1).to) NAPS.push({ from: t, x: v.mate.x }) } else if (NAPS.length && !NAPS.at(-1).to) NAPS.at(-1).to = t
}
const nap = t => NAPS.find(n => t >= n.from && t < (n.to ?? Infinity) && t < WON)
function snore(g, n, y, t, size) {
  for (let i = 0; i < 3; i++) {
    const age = (t - n.from) / 2.7 - i / 3, f = age % 1
    if (age < 0) continue
    g.save(); g.globalAlpha = Math.sin(Math.PI * f); g.fillStyle = '#fff'; g.strokeStyle = '#3c5a78'; g.lineWidth = 6 * size; g.lineJoin = 'round'; g.font = `900 ${(26 + 30 * f) * size}px Nunito`
    const x = X(n.x) + (14 + f * 46 + Math.sin(f * 7) * 9) * size; g.strokeText('Z', x, y - f * 128 * size); g.fillText('Z', x, y - f * 128 * size); g.restore()
  }
}

function screen(who, t) {
  const s = who === 'hare' ? HARE : MOLE, upper = who === 'hare', c = createCanvas(SW, SH), g = c.getContext('2d')
  g.fillStyle = '#0a0a0f'; g.fillRect(0, 0, SW, SH)
  const now = latest(s.views, t) ?? (upper ? s.views[0] : null), power = latest(s.power, t)
  if (power && !power.on || !now || power?.on && now.t < power.t) { // off, or on and not in the game yet
    const age = power && !power.on ? t - power.t : 9
    if (age < 0.4) { g.fillStyle = `rgba(230,240,255,${1 - age / 0.4})`; g.fillRect(SW / 2 - 400 * (1 - age / 0.4), SH / 2 - 2, 800 * (1 - age / 0.4), 4) }
    if (power?.on) for (let i = 0; i < 3; i++) blob(g, SW / 2 - 34 + i * 34, SH / 2, 8, 8, `rgba(200,210,230,${0.25 + 0.6 * clamp(Math.sin(t * 5 - i * 0.9))})`)
    return c
  }
  const v = now.v, cam = camera(s, t), lit = v.won ? ease((t - WON) / 1.8) : 0, at = place(s, t), px = x => SW / 2 + X(x - cam)
  const half = (up, own) => { g.save(); g.beginPath(); g.rect(0, up ? 0 : GROUND, SW, up ? GROUND + 12 : SH); g.clip(); g.translate(SW / 2 - X(cam), GROUND); up ? above(g, v, s, t, own) : below(g, v, s, t, own); g.restore() }
  if (lit) { // the other half comes into the light
    g.save(); g.beginPath(); g.arc(px(38), GROUND, 20 + lit * 1100, 0, 7); g.clip(); half(!upper, false); g.restore()
  }
  half(upper, true)
  g.save(); g.translate(SW / 2 - X(cam), GROUND)
  const sleeps = upper && nap(t)
  if (v.won) ending(g, t, lit > 0.12 ? null : who)
  else if (upper) hare(g, at.x, at.y, t, at.going, sleeps ? t - sleeps.from - 0.8 : 0)
  else { lamp(g, at.x, FLOOR(at.x)); mole(g, at.x, FLOOR(at.x), t, at.going) }
  if (sleeps) { blob(g, X(sleeps.x), 4, 30, 9 + 3 * Math.sin(t * 2), '#5d4330'); snore(g, sleeps, -12, t, 1) }
  g.restore()
  // Its own words, and those that come out of the dark.
  const mine = speech(s.own, t), theirs = speech(s.heard, t), HW = '#ffffff', MW = '#ffe3b0'
  if (v.won) {
    for (const [e, isHare] of [[mine, upper], [theirs, !upper]]) if (e) bubble(g, e.text, isHare ? px(38.2) : px(36), GROUND - (isHare ? 150 : 70), true, e.age, e.left, isHare ? HW : MW, isHare ? 20 : -999)
  } else {
    if (mine) upper ? bubble(g, mine.text, px(at.x) + 22, GROUND - 122 - at.y * U, true, mine.age, mine.left, HW) : bubble(g, mine.text, px(at.x) + 10, GROUND + 196, false, mine.age, mine.left, MW)
    if (theirs) {
      const ey = upper ? GROUND + 92 : GROUND - 74, k = ease(theirs.age / 0.3) * ease(theirs.left / 0.3) // two eyes in the dark
      for (const d of [-13, 13]) { blob(g, SW / 2 + d, ey, 8, 10 * k, `rgba(255,240,200,${k})`); blob(g, SW / 2 + d + 2, ey, 3.5, 5 * k, '#0a0a0f') }
      bubble(g, theirs.text, SW / 2, ey + (upper ? 18 : -18), !upper, theirs.age, theirs.left, upper ? MW : HW)
    }
  }
  const woke = [s.views[0], power?.on && s.views.find(w => w.t >= power.t)].find(w => w && t >= w.t && t - w.t < 0.6)
  if (woke) { g.fillStyle = `rgba(10,10,15,${1 - (t - woke.t) / 0.6})`; g.fillRect(0, 0, SW, SH) }
  return c
}

// The whole land, as it stands on computer 1: both halves, put together from what the two saw.
const ALL = HARE.views.find(v => v.v.won).v.sees
const WHEN = { gate: first(HARE, v => has(v, 'gate')?.open), wheels: first(HARE, v => has(v, 'wheels')?.turned), patches: first(HARE, v => has(v, 'patches')?.jumped), ropes: first(MOLE, v => has(v, 'ropes')?.pulled), water: first(MOLE, v => has(v, 'water')?.dry) }
function whole(g, t, half) {
  const on = kind => t >= WHEN[kind]
  const sees = ALL.map(x => ({ ...x, ...({ gate: { open: on('gate') }, wheels: { turned: on('wheels') ? x.turned : null }, patches: { jumped: null }, ropes: { pulled: on('ropes') ? x.pulled : null },
    water: { dry: on('water'), pours: on('water') ? null : has({ sees: ALL }, 'wheels').turned } }[x.is]) }))
  const v = { sees, won: t >= WON }
  below(g, v, MOLE, t, true, 22.2, half); g.save(); g.beginPath(); g.rect(X(22.2 - half), -900, X(2 * half), 912); g.clip(); above(g, v, HARE, t, true, 22.2, half); g.restore()
  if (v.won) return ending(g, t)
  const h = place(HARE, t), m = place(MOLE, t), sleeps = nap(t)
  hare(g, h.x, h.y, t, h.going, sleeps ? t - sleeps.from - 0.8 : 0); mole(g, m.x, FLOOR(m.x), sleeps ? 0 : t, m.going)
  if (sleeps) snore(g, sleeps, FLOOR(sleeps.x) - 70, t, 2.6)
}

const CABLE = f => { const x = mix(702, 1430, f); return [x, mix(985, 893, f) + 62 * Math.sin(Math.PI * f) ** 0.8] }
function picture(film) {
  const t = START + film, c = createCanvas(1920, 1080), g = c.getContext('2d')
  const b = g.createLinearGradient(0, 0, 0, 1080); b.addColorStop(0, '#efe9dd'); b.addColorStop(0.8, '#e2d8c6'); b.addColorStop(1, '#cdbfa6'); g.fillStyle = b; g.fillRect(0, 0, 1920, 1080)
  const power = latest(MOLE.power, t), off = power && !power.on, joined = MOLE.views[0].t < t && !off && !(power?.on && latest(MOLE.views, t).t < power.t)
  // the cable grows out of the box, and what runs along it
  const grown = ease((film - 5) / 1.5), pts = Array.from({ length: 61 }, (_, i) => CABLE(i / 60 * grown))
  if (grown) { line(g, pts, 13, '#3a3b42'); line(g, pts, 5, joined ? '#7d8796' : '#55575f') }
  for (const w of MOLE.wire) {
    const k = (t - w.t + (w.out ? 0 : 0.35)) / 0.35
    if (k > 0 && k < 1) { const [x, y] = CABLE(w.out ? 1 - k : k); blob(g, x, y, 17, 17, 'rgba(255,214,90,.35)'); blob(g, x, y, 8, 8, '#ffe27a') }
  }
  for (const [x, who] of [[40, 'hare'], [980, 'mole']]) {
    box(g, x + 395, 740, 110, 150, 6, '#4a4c54'); box(g, x + 310, 880, 280, 18, 9, '#3a3b42')
    g.save(); g.shadowColor = 'rgba(60,40,10,.35)'; g.shadowBlur = 40; g.shadowOffsetY = 14; box(g, x, 50, 900, 700, 26, '#2a2b31'); g.restore()
    g.save(); g.beginPath(); g.roundRect(x + 20, 70, SW, SH, 10); g.clip(); g.drawImage(screen(who, t), x + 20, 70)
    if (who === 'hare' && film < 5.4) { g.fillStyle = `rgba(10,10,15,${1 - ease((film - 4.5) / 0.8)})`; g.fillRect(x + 20, 70, SW, SH) }
    g.restore(); blob(g, x + 450, 730, 5, 5, who === 'mole' && !joined ? '#6b3530' : '#7fd38a')
  }
  // The land itself: at the beginning and the end it fills everything, in between it is a small box at computer 1.
  const near = film < BACK ? 1 - ease((film - 2.6) / ZOOM) : ease((film - BACK) / ZOOM), z = 0.19 * (0.86 / 0.19) ** near
  const [x0, y0, x1, y1] = [mix(278, 0, near), mix(914, 0, near), mix(702, 1920, near), mix(1052, 1080, near)]
  g.save(); g.shadowColor = `rgba(60,40,10,${0.4 * (1 - near)})`; g.shadowBlur = 26; g.shadowOffsetY = 8; box(g, x0 - 7, y0 - 7, x1 - x0 + 14, y1 - y0 + 14, 14, '#3a3b42'); g.restore()
  g.save(); g.beginPath(); g.roundRect(x0, y0, x1 - x0, y1 - y0, 9 * (1 - near)); g.clip()
  g.translate((x0 + x1) / 2, mix(980, 560, near)); g.scale(z, z); g.translate(-X(22.2), 0); whole(g, t, near > 0 && near < 1 ? 50 : 23); g.restore()
  const dark = 1 - ease(film / 0.7) * ease((LENGTH - film) / 0.9)
  if (dark > 0) { g.fillStyle = `rgba(12,12,16,${dark})`; g.fillRect(0, 0, 1920, 1080) }
  return c
}

console.log(`${LENGTH.toFixed(1)} s; the clocks are ${(SHIFT * 1000).toFixed(0)} ms apart`)
if (AT) writeFileSync(OUT, picture(+AT).toBuffer('image/png'))
else {
  const ff = spawn('ffmpeg', ['-loglevel', 'error', '-y', '-f', 'rawvideo', '-pix_fmt', 'rgba', '-s', '1920x1080', '-r', `${FPS}`, '-i', '-',
    '-c:v', 'libx264', '-preset', 'medium', '-crf', '17', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', OUT], { stdio: ['pipe', 'inherit', 'inherit'] })
  for (let i = 0; i < LENGTH * FPS; i++) if (!ff.stdin.write(picture(i / FPS).data())) await once(ff.stdin, 'drain')
  ff.stdin.end(); const [code] = await once(ff, 'close'); process.exit(code)
}
