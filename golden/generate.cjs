// Runs a browser companion (copied unchanged into companion-<version>/)
// through scripted and seeded random scenarios with a fake clock, and
// records everything it sends and speaks. The Rust core must reproduce the
// transcript exactly: see crates/core/tests/golden.rs.
//
//   node golden/generate.cjs testdata/frames-v0.6.txt testdata/golden-v0.6.json
//   node golden/generate.cjs testdata/frames-v0.8.txt testdata/golden-v0.8.json v0.8
//   node golden/generate.cjs testdata/frames-v0.9.txt testdata/golden-v0.9.json v0.9
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const [framesFile, outFile, version = "v0.6"] = process.argv.slice(2);
const v09 = version === "v0.9";
const v08 = version === "v0.8" || v09;
// Frame indices below are those of frames-v0.6.txt. From v0.8 the Utility
// block before frame 405 has six more frames. From v0.9 the 143 synced-rate
// pairs (frames 70 to 212) are 24 single readings, so later frames move
// back 119; the save and pop-up frames come just before the version reply.
const at8 = i => v09 && i >= 213 ? i - 119 : i;
const at = i => at8(v08 && i >= 405 ? i + 6 : i);
const frames = fs.readFileSync(framesFile, "utf8").trim().split(/\s+/)
  .map(hex => [240, ...Buffer.from(hex, "hex"), 247]);
const sources = ["panel.js", "matrix-focus.js"]
  .map(f => fs.readFileSync(path.join(__dirname, "companion-" + version, f), "utf8"));

const LIFECYCLE = new Map([
  ["Waiting for the MicroFreak. Retrying automatically.", {waiting: true}],
  ["Matrix speech resumed.", {resumed: true}],
]);
const IGNORED = new Set(["", "Waiting for matrix focus.", "Matrix speech stopped.", "MicroFreak disconnected."]);
const BUTTONS = {read94: "read94", read92: "read92", lfo: "lfoHz", tempo: "tempo", utility: "menu", training: "training"};

async function run(steps) {
  let now = 1000, timerId = 0, stopping = false;
  const timers = new Map(), nodes = new Map(), transcript = [];
  const later = (fn, delay) => { timers.set(++timerId, {fn, at: now + delay}); return timerId; };
  function advance(ms) {
    const end = now + ms;
    while (timers.size) {
      const [id, timer] = [...timers].sort((a, b) => a[1].at - b[1].at)[0];
      if (timer.at > end) break;
      timers.delete(id);
      now = timer.at;
      timer.fn();
    }
    now = end;
  }
  function element(id) {
    if (!nodes.has(id)) {
      const node = {setAttribute(k, v) {
        this[k] = v;
        if (id === "training" && k === "aria-pressed" && !stopping) transcript.push({at: now, training: v === "true"});
      }};
      if (id === "status" || id === "lesson") {
        let text = "";
        Object.defineProperty(node, "textContent", {get: () => text, set(v) {
          text = v;
          if (stopping) return;
          if (id === "lesson") {
            const t = v.replace(/ $/, "");
            if (t) transcript.push({at: now, lesson: t});
          } else if (LIFECYCLE.has(v)) transcript.push({at: now, ...LIFECYCLE.get(v)});
          else if (!IGNORED.has(v)) {
            // Native menu speech omits the frozen companions’ repeated prefix.
            transcript.push({at: now, speak: v.replace(/^Utility, /, "")});
          }
        }});
      }
      nodes.set(id, node);
    }
    return nodes.get(id);
  }
  const input = {name: "MicroFreak", state: "connected", async open() {}, async close() {}};
  const output = {...input, send(packet) { transcript.push({at: now, send: Array.from(packet)}); }};
  const context = vm.createContext({
    Date: {now: () => now}, setTimeout: later, clearTimeout: id => timers.delete(id),
    document: {getElementById: element}, window: {addEventListener() {}},
    navigator: {requestMIDIAccess: async () => ({inputs: new Map([[1, input]]), outputs: new Map([[2, output]])})},
  });
  for (const source of sources) vm.runInContext(source, context);
  for (const step of steps) {
    if (step.start) await element("start").onclick();
    else if (step.stop) { stopping = true; element("stop").onclick(); await new Promise(r => setImmediate(r)); }
    else if (step.advance !== undefined) advance(step.advance);
    else if (step.frame !== undefined) input.onmidimessage({data: frames[step.frame]});
    else if (step.midi) input.onmidimessage({data: step.midi});
    else if (step.command) element(BUTTONS[step.command]).onclick();
  }
  return transcript;
}

// Firmware reply encoding, as check-recovery.cjs does it.
function reply(address, amount = 0) {
  const flags = ((address >>> 9) & 64) | ((address >>> 2) & 32) | ((amount >>> 11) & 16) | ((amount >>> 4) & 8);
  return [240, 0, 32, 107, 7, 127, 0, 5, 75, flags, (address >>> 8) & 127, address & 127, (amount >>> 8) & 127, amount & 127, 247];
}

// Selector 31: the reply words followed by the value text.
function textReply(address, amount, text) {
  const frame = reply(address, amount);
  frame.pop();
  frame[7] = 5 + text.length;
  return [...frame, ...Buffer.from(text, "latin1"), 247];
}
const MENU_TEXTS = ["", "Velocity", "Aftertouch", "C#", "-3", "444.57Hz\n14", "OFF", "BOTH", "0.001 st", "Yes", "\u00e9t\u0001"];
const SAVE_TEXTS = ["", "Test preset 42", "TeSt preset 42", "Te t", "Preset saved", "Memory Protect\nON", " a\n", "\u0001x"];
const SAVE_AMOUNTS = [0x5a28, 305 | (4 << 9), 300 | (3 << 9), 511 | (13 << 9), 0, 11 << 9];

function scripted() {
  // The steps of check-companion.cjs and check-recovery.cjs, with explicit time.
  const s = [{start: true}, {advance: 50}];
  const f = i => s.push({frame: at(i)}, {advance: 20});
  f(0); f(405); f(411);
  for (const i of [415, 416, 417, 414, 413, 412]) f(i);
  s.push({midi: [176, 9, 81]}, {advance: 3001}, {midi: [176, 9, 81]});
  f(411);
  s.push({midi: [176, 9, 5]}); f(418); f(411);
  s.push({advance: 3001});
  for (const i of [419, 421, 423, 420, 422, 424, 425, 426, 427, 428]) f(i);
  f(411); f(411);
  f(406); f(407); f(408);
  s.push({command: "training"}); f(410);
  for (let i = 0; i < 70; i++) s.push({frame: i}, {advance: 20});
  for (let i = 70; i < frames.length; i++) s.push({frame: i}, {advance: 20});
  s.push({advance: 1900}, {midi: reply(0)}, {advance: 250}, {midi: reply(250)}, {command: "training"},
    {midi: reply(122, 32768)}, {command: "training"});
  for (let i = 0; i < 40; i++) s.push({midi: [176, 93, i]}, {advance: 3});
  s.push({advance: 4000}, {midi: reply(58)}, {midi: reply(48)}, {midi: reply(60, 430)}, {advance: 3100},
    {midi: [176, 93, 70]}, {midi: reply(60, 520)}, {midi: reply(48)}, {advance: 200});
  for (const c of ["read94", "read92", "lfo", "tempo", "utility"]) s.push({command: c}, {advance: 30});
  s.push({midi: reply(63 | (5 << 6), 0)}, {midi: [240, 0, 32, 107, 7, 127, 0, 5, 75, 0, 0, 63, 4, 7, 247]}, {advance: 2000});
  if (v08) {
    // Explicit reads of every recorded Utility frame, then a polled walk:
    // open, browse, edit, turn through values, leave, close.
    for (let i = at8(219); i <= at8(390); i++) s.push({command: "utility"}, {frame: i}, {advance: 30});
    s.push({advance: 3100});
    const walk = [[57 | 128, 0x5dfc, ""], [57 | 128 | (4 << 8), 0x5a28, "Aftertouch"],
      [57 | 128 | 64 | (4 << 8), 0x5a28, "Aftertouch"], [57 | 128 | 64 | (4 << 8), 0x5a28, "Velocity"],
      [57 | 128 | 64 | (4 << 8), 0x5a28, "Velocity"], [57 | 128 | 64 | (4 << 8), 0x5a28, "Aftertouch"],
      [57 | 128 | (4 << 8), 0x5a28, "Aftertouch"], [57 | 128 | (2 << 8), 0x5d08, "444.57Hz\n14"],
      [57 | 128 | (9 << 8), 0x1234, "x"], [57, 0, ""]];
    for (const [address, amount, text] of walk) {
      s.push({frame: 0}, {advance: 5}, {midi: textReply(address, amount, text)}, {advance: 250});
      s.push({midi: reply(48)}, {advance: 20});
    }
    s.push({frame: 0}, {advance: 250}, {midi: reply(48)}, {advance: 250}, {frame: 0}, {advance: 250}, {midi: reply(48)}, {advance: 20});
  }
  if (v09) {
    // Synced rates through selectors 32 and 33 (frames 70 to 93).
    s.push({command: "read94"}, {advance: 30}, {frame: 75}, {frame: 86}, {advance: 30}, {midi: reply(48)}, {advance: 30});
    s.push({command: "read92"}, {advance: 30}, {frame: 93}, {advance: 1900}, {frame: 76}, {frame: 93}, {advance: 30}, {midi: reply(48)});
    // Explicit reads of the recorded save and pop-up frames, then a polled
    // save: slot, turn, category, name, cursor, a character, saved.
    for (let i = 316; i <= 329; i++) s.push({command: "utility"}, {frame: i}, {advance: 30});
    const walk = [[57 | (1 << 8), 300 | (3 << 9), "Test preset 42"], [57 | (1 << 8), 305 | (3 << 9), "Test preset 42"],
      [57 | (1 << 8), 305 | (3 << 9), "Test preset 42"], [57 | (2 << 8), 305 | (3 << 9), "Test preset 42"],
      [57 | (2 << 8), 305 | (4 << 9), "Test preset 42"], [57 | (3 << 8), 305 | (4 << 9), "Test preset 42"],
      [57 | (3 << 8) | (2 << 10), 305 | (4 << 9), "Test preset 42"], [57 | (3 << 8) | (2 << 10), 305 | (4 << 9), "TeSt preset 42"],
      [57 | (3 << 8) | (13 << 10), 305 | (4 << 9), "TeSt preset 42"], [57 | 64, 0, "Preset saved"], [57 | 64, 0, "Preset saved"],
      [57, 0, ""], [57 | 64, 0, "Preset saved"], [57 | 128 | (4 << 8), 0x5a28, "Aftertouch"], [57 | 64, 0, "Memory Protect\nON"],
      [57 | 128 | (4 << 8), 0x5a28, "Aftertouch"], [57 | (1 << 8), 0, ""], [57, 0, ""]];
    for (const [address, amount, text] of walk) {
      s.push({frame: 0}, {advance: 5}, {midi: textReply(address, amount, text)}, {advance: 250});
      s.push({midi: reply(48)}, {advance: 20});
    }
  }
  s.push({stop: true});
  return s;
}

// Training lessons while one control keeps moving (from v0.9): spoken once,
// again after a 2-second rest, and at once for any other lesson. Replies under
// 1500 ms apart answer the pending selector 10; after a longer rest the
// companion has re-read the state with selector 7.
function lessonRepeats() {
  const s = [{start: true}, {advance: 50}, {command: "training"}, {advance: 20}, {midi: reply(122, 0x8000)}, {advance: 20}];
  const event = (code, selector = 10) => s.push({midi: reply(58 | ((selector - 7) << 6), 0xc000 | code)});
  event(0x0b23); s.push({advance: 100});
  event(0x1323); s.push({advance: 100});
  for (let i = 0; i < 4; i++) { event(0x0b23); s.push({advance: 1400}); }
  event(0x0b23); s.push({advance: 2001});
  event(0x0b23, 7); s.push({advance: 50});
  event(0x0344); s.push({advance: 50});
  event(0x0b23); s.push({advance: 50});
  event(0x0a23); s.push({advance: 50});
  event(0x0a23); s.push({advance: 50});
  s.push({command: "training"}, {advance: 20}, {midi: reply(186, 0)}, {advance: 20},
    {command: "training"}, {advance: 20}, {midi: reply(122, 0x8000)}, {advance: 20});
  event(0x0a23); s.push({advance: 50});
  s.push({stop: true});
  return s;
}

function random(seed, length) {
  let x = seed >>> 0 || 1;
  const rnd = n => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x % n; };
  const s = [{start: true}];
  for (let i = 0; i < length; i++) {
    const r = rnd(100);
    if (r < 25) s.push({advance: [1, 5, 8, 20, 180, 400, 1500, 1800, 1801, 3001][rnd(10)] + rnd(3)});
    else if (r < 45) s.push({frame: rnd(frames.length)});
    else if (r < 52) s.push({midi: reply(rnd(35) | (rnd(2) << 6) | (rnd(512) << 7), rnd(65536))});
    else if (r < 58) s.push({midi: reply(48 + rnd(7) | (rnd(4) << 6) | (rnd(4) ? 0 : 0x8000), [0x6554, 0x7473, 0x0020, 0, 0x0a41][rnd(5)])});
    else if (r < 62 && v09) s.push({midi: reply(56 | (rnd(16) << 6), [rnd(8), rnd(14), 65535, 40][rnd(4)])});
    else if (r < 62) s.push({midi: reply(56 | (rnd(13) << 6), rnd(8))});
    else if (r < 67) s.push({midi: reply(58 | (rnd(4) << 6), [0, 0x8000, 0xc000 | rnd(400), 0x4000 | rnd(0x3fff + 1), 0xe000 | rnd(0x1fff), 0x7fff][rnd(6)])});
    else if (r < 72) s.push({midi: reply([62, 61, 60, 59][rnd(4)] | (rnd(1024) << 6), rnd(65536))});
    else if (r < 74 && v09) s.push({midi: textReply(57 | (rnd(2) << 6) | (rnd(3) ? 0 : 128) | (rnd(4) << 8) | (rnd(16) << 10),
      SAVE_AMOUNTS[rnd(SAVE_AMOUNTS.length)], (rnd(2) ? SAVE_TEXTS : MENU_TEXTS)[rnd(8)])});
    else if (r < 74 && v08) s.push({midi: textReply(57 | (rnd(2) << 6) | (rnd(4) ? 128 : 0) | (rnd(10) << 8),
      [0x5a28, 0x5cc0, 0x5d08, 0, 0x1234][rnd(5)], MENU_TEXTS[rnd(MENU_TEXTS.length)])});
    else if (r < 74) s.push({midi: reply([126, 61, 2 * 64 + 2 * 4096 + 61, 2048 | (2 * 64) | 61][rnd(4)], rnd(65536))});
    else if (r < 79) s.push({midi: [240, 0, 32, 107, 7, 127, 0, 5, 75, 0, 0, 63, rnd(12), rnd(14), 247]});
    else if (r < 89) s.push({midi: [176 | rnd(16), [9, 9, 91, 92, 93, 94, 74][rnd(7)], rnd(128)]});
    else if (r < 92) s.push({midi: [192 | rnd(16), rnd(128)]});
    else if (r < 99) s.push({command: ["read94", "read92", "lfo", "tempo", "utility", "training"][rnd(6)]});
    else s.push({midi: [144, 60, 100]});
  }
  s.push({advance: 5000}, {stop: true});
  return s;
}

(async () => {
  const scenarios = [{name: "scripted", steps: scripted()}];
  if (v09) scenarios.push({name: "lesson-repeats", steps: lessonRepeats()});
  for (let seed = 1; seed <= 24; seed++) scenarios.push({name: "random-" + seed, steps: random(seed * 2654435761, 500)});
  for (const scenario of scenarios) scenario.transcript = await run(scenario.steps);
  fs.writeFileSync(outFile, JSON.stringify({companion: version, frames: path.basename(framesFile), scenarios}));
  const counts = scenarios.map(s => s.transcript.filter(e => e.speak || e.lesson).length);
  console.log("Wrote " + scenarios.length + " scenarios; spoken entries per scenario: " + counts.join(", "));
})().catch(e => { console.error(e); process.exitCode = 1; });
