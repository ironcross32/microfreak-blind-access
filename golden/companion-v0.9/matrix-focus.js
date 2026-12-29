"use strict";
const sources = ["Cycling envelope", "Envelope", "LFO", "Pressure", "Key or arpeggiator"];
const columns = ["Pitch", "Wave", "Timbre", "Filter cutoff", "Assign 1", "Assign 2", "Assign 3"];
const targetNames = new Map([
  [0x0000, "Oscillator type"], [0x0001, "Oscillator wave"], [0x0003, "Oscillator timbre"],
  [0x0005, "Oscillator shape"], [0x0101, "Filter cutoff"], [0x0102, "Filter resonance"],
  [0x0201, "Cycling envelope rise"], [0x0203, "Cycling envelope fall"], [0x0204, "Cycling envelope hold"],
  [0x0206, "Cycling envelope amount"], [0x0300, "Glide"], [0x0402, "Sequence division"],
  [0x0403, "Tempo"], [0x0501, "LFO division"], [0x0502, "LFO rate"],
  [0x0601, "Envelope attack"], [0x0602, "Envelope decay and release"],
  [0x0603, "Envelope sustain"], [0x0605, "Filter amount"]
]);

function decodeWords(d) {
  if (d.length !== 15 || ![240, 0, 32, 107, 7, 127].every((n, i) => d[i] === n)
      || d[7] !== 5 || d[8] !== 75 || d[14] !== 247 || (d[9] & 7)) return null;
  const flags = d[9];
  function word(i, highFlag, lowFlag) {
    return ((d[i] | (flags & highFlag ? 128 : 0)) << 8) | d[i + 1] | (flags & lowFlag ? 128 : 0);
  }
  const address = word(10, 64, 32);
  return {address, amount: word(12, 16, 8)};
}
function decodeFocus(d) {
  const words = decodeWords(d);
  if (!words) return null;
  const {address, amount} = words;
  const cell = address & 63;
  if (cell >= 35) return null;
  return {cell, selecting: Boolean(address & 64), target: address >>> 7,
    amount: amount >= 32768 ? amount - 65536 : amount};
}

function assignment(target) {
  if (target === 511) return "unrecognized assignment";
  const group = target >>> 4, index = target & 15;
  if (group >= 10 && group <= 16 && index < 5)
    return sources[index] + " to " + columns[group - 10] + " depth";
  const id = group * 256 + index;
  return targetNames.get(id) || "destination ID " + id;
}

function describe(current, previous) {
  const {cell, selecting, target, amount} = current;
  const column = cell % 7;
  const mode = selecting ? "Selecting route" : "Editing depth";
  const route = sources[Math.floor(cell / 7)] + " to " + columns[column]
    + (column < 4 ? "" : ", " + assignment(target));
  const pct = Math.abs(amount) * 100 / 32768;
  const depth = amount === 0 ? "zero" : (amount < 0 ? "minus " : "plus ")
    + (pct < 0.05 ? "less than 0.1" : String(Number(pct.toFixed(1)))) + " percent";
  if (!previous || previous.cell !== cell || previous.target !== target)
    return route + ", " + depth + ". " + mode + ".";
  if (previous.selecting !== selecting) return mode + ", " + depth + ".";
  if (previous.amount !== amount) return depth + ".";
  return "";
}

const element = id => document.getElementById(id);
let active, serial = 0;
function status(message) { element("status").textContent = message; }
// Panel-transmitted CC 9 values on 5.0.0.2084. Vocoder is last on the panel.
const engines = new Map([
  [5, "Basic Waves"], [11, "Super Wave"], [17, "Wavetable"], [23, "Harmo"],
  [29, "Karplus Strong"], [34, "Virtual Analog"], [40, "Waveshaper"],
  [46, "Two Operator FM"], [52, "Formant"], [58, "Chords"], [64, "Speech"],
  [69, "Modal"], [75, "Noise"], [87, "Bass"], [93, "Saw X"], [98, "Harm"],
  [104, "Wave User"], [110, "Sample"], [116, "Scan Grains"],
  [122, "Cloud Grains"], [127, "Hit Grains"], [81, "Vocoder"]
]);
const commonDivisions = ["whole note", "half note", "half note triplet", "quarter note",
  "quarter note triplet", "eighth note", "eighth note triplet", "sixteenth note",
  "sixteenth note triplet", "thirty-second note"];
const rateControls = new Map([
  [94, {name: "LFO", divisions: ["eight whole notes", "four whole notes", "two whole notes", ...commonDivisions]}],
  [92, {name: "Arpeggiator or sequencer", divisions: [...commonDivisions, "thirty-second note triplet"]}]
]);
function requestRates(session, cc) {
  if (cc) session.readRates.add(cc);
  if (session.rateTimer) return;
  session.rateTimer = setTimeout(() => {
    session.rateTimer = null;
    requestRates(session);
  }, 1800);
  session.rateReplies = new Map();
  sendSelector(session, 32);
  sendSelector(session, 33);
}
// Selectors 32 (LFO) and 33 (arp or sequencer) reply like the mode selectors,
// tag 56 with table index 14 and 15, carrying the raw division index.
function receiveRate(session, index, amount) {
  if (!session.rateTimer) return;
  const cc = index === 14 ? 94 : 92;
  const signed = amount >= 32768 ? amount - 65536 : amount;
  session.rateReplies.set(cc, Math.min(Math.max(signed, 0), rateControls.get(cc).divisions.length - 1));
  if (session.rateReplies.size < 2) return;
  clearTimeout(session.rateTimer);
  session.rateTimer = null;
  const messages = [];
  for (const [cc, control] of rateControls) {
    const division = session.rateReplies.get(cc);
    if (session.readRates.has(cc) ||
        (session.lastRates.has(cc) && session.lastRates.get(cc) !== division)) {
      messages.push(control.name + ", " + control.divisions[division] + ".");
    }
    session.lastRates.set(cc, division);
  }
  session.readRates.clear();
  if (messages.length) {
    clearTimeout(session.repeatTimer);
    parameterSpeech(session,messages.join(" "));
  }
}
// The sixteen Utility item tables in firmware 5.0.0.2084, by the low half of
// their address as selector 31 reports it, in the page order of menuPages.
const menuTables = [0x5dfc, 0x5cc0, 0x5c80, 0x5a88, 0x5a28, 0x5a70, 0x594c, 0x5c38,
  0x5e0c, 0x5e94, 0x59ec, 0x5b98, 0x5cf0, 0x5d08, 0x5e54, 0x5e74];
// Ordered like the sixteen Utility item tables in firmware 5.0.0.2084.
const menuPages = [
  ["Preset", "Global"],
  ["Voice", "Modulations", "Preset Volume", "Scale", "Seq/Arp", "Vocoder"],
  ["MIDI", "Sync", "CV/Gate", "Controls", "Global Scale", "Master Tuning", "Mic Setting", "Misc"],
  ["Back", "Bend Range", "Glide Mode", "Unison Spread", "Unison Count"],
  ["Back", "Env Legato", "Env Snap", "LFO Retrig", "Press Mode", "Key/Arp Mode", "Velo Amp Mod"],
  ["Back", "Scale", "Root Note"],
  ["Back", "Seq Length", "Default Gate Length", "Seq 1 Smooth", "Seq 2 Smooth", "Seq 3 Smooth", "Seq 4 Smooth"],
  ["Back", "Vocoder Hiss Mode", "Vocoder Hiss Vol."],
  ["Back", "Input Chan", "Output Chan", "Output Dest", "Local", "Arp/Seq Midi Out", "Thru", "Knob Send CCs", "Merge"],
  ["Back", "Source", "Clock", "Global Tempo"],
  ["Back", "Pitch Format", "Gate Format", "Pressure Range", "0V Reference", "1V Reference"],
  ["Back", "Knob Catch", "Click to Load", "Osc Knob Speed", "KBD Sensitivity", "Aftertouch Curve", "Velocity Curve", "Relative Bend"],
  ["Back", "Scale", "Root Note"],
  ["Back", "Cent Offset", "A Reference"],
  ["Back", "Mic Gain", "Noise Gate", "Mic Detection"],
  ["Back", "Mem protect", "Oct LED Blink", "Reset settings"]
];
// Display words for Utility values, spoken in full.
const valueWords = new Map([
  ["OFF", "Off"], ["ON", "On"], ["BOTH", "Both"], ["USB+KBD", "USB and keyboard"],
  ["MIDI+KBD", "MIDI and keyboard"], ["BOTH+KBD", "Both and keyboard"], ["Int", "Internal"],
  ["HarmoMinor", "Harmonic minor"], ["Penta", "Pentatonic"], ["Lin", "Linear"],
  ["Log", "Logarithmic"], ["Exp", "Exponential"], ["1V/Oct", "1 volt per octave"],
  ["Hz/V", "Hertz per volt"], ["1.2V/Oct", "1.2 volts per octave"], ["S-trig", "S-trigger"],
  ["V-Trig 5V", "V-trigger, 5 volts"], ["V-Trig 12V", "V-trigger, 12 volts"],
  ["2PPQ", "2 pulses per quarter note"], ["24PPQ", "24 pulses per quarter note"],
  ["48PPQ", "48 pulses per quarter note"]
]);
// The display text of a Utility value, as words.
function spokenValue(text, page, item) {
  const lines = text.split("\n").map(s => s.trim()).filter(Boolean);
  // A Reference shows hertz over the cent offset. The display rounds the whole
  // hertz before appending hundredths, so speak the exact pitch from the cents.
  if (page === 14 && item === 2 && lines.length === 2 && /^-?\d+$/.test(lines[1])) {
    return Number((440 * 2 ** (Number(lines[1]) / 1200)).toFixed(2)) + " hertz";
  }
  const t = lines.join(", ");
  let m;
  if (valueWords.has(t)) return valueWords.get(t);
  if ((m = /^([A-G])(#?)(-?\d+)?$/.exec(t))) return m[1] + (m[2] ? " sharp" : "") + (m[3] === undefined ? "" : " " + m[3]);
  if ((m = /^(-?\d+)dB$/.exec(t))) return m[1] + " decibels";
  if ((m = /^(\d+)%$/.exec(t))) return m[1] + " percent";
  if ((m = /^(\d+)V$/.exec(t))) return m[1] + (m[1] === "1" ? " volt" : " volts");
  if ((m = /^(-?[\d.]+) st$/.exec(t))) return m[1] + " semitones";
  if ((m = /^(-?[\d.]+)Hz$/.exec(t))) return m[1] + " hertz";
  if (/^-?\d+$/.test(t)) {
    if (page === 2 && item === 2) return t + " decibels";   // Preset Volume
    if (page === 14 && item === 1) return t + " cents";     // Cent Offset
  }
  return t;
}
// Saving a preset: the twelve categories in firmware order.
const saveCategories = ["Bass", "Brass", "Keys", "Lead", "Organ", "Pad", "Percussion",
  "Sequence", "SFX", "Strings", "Template", "Vocoder"];
// The name character under the cursor, as words.
function spokenCharacter(c) {
  if (c === undefined) return "blank";
  if (c === " ") return "space";
  return (/[A-Z]/.test(c) ? "capital " : "") + c;
}
// Speech for one save-screen reading: the whole screen on a new step or an
// explicit read, otherwise only what changed.
function describeSave(state, previous, explicit) {
  const {step, slot, category, cursor, name} = state;
  const categoryName = saveCategories[category] || "category " + category;
  const character = spokenCharacter(name[cursor]);
  if (explicit || !previous || previous.step !== step) {
    if (step === 1) return "Save preset, slot " + (slot + 1) + (name.trim() ? ", " + name.trim() : "") + ".";
    if (step === 2) return "Save category, " + categoryName + ".";
    return "Save name, " + (name.trim() || "blank") + ", position " + (cursor + 1) + ", " + character + ".";
  }
  if (step === 1 && previous.slot !== slot) return "Slot " + (slot + 1) + ".";
  if (step === 2 && previous.category !== category) return categoryName + ".";
  if (step === 3 && previous.cursor !== cursor) return "Position " + (cursor + 1) + ", " + character + ".";
  if (step === 3 && previous.name !== name) return character + ".";
  return "";
}
// A pop-up message's lines, as one sentence.
function spokenMessage(text) {
  return text.split("\n").map(s => s.trim()).filter(Boolean).join(", ") + ".";
}
// Selector 31: the usual reply words, tag 57, followed by the value text.
function decodeMenuText(d) {
  if (d.length < 15 || d.length !== d[7] + 10 || d[7] < 5 || d[8] !== 75 || d[d.length - 1] !== 247) return null;
  const words = decodeWords([...d.slice(0, 7), 5, ...d.slice(8, 14), 247]);
  if (!words || (words.address & 63) !== 57) return null;
  let text = "";
  for (const c of d.slice(14, -1)) text += c >= 32 && c < 127 || c === 10 ? String.fromCharCode(c) : " ";
  return {...words, text};
}
function receiveMenu(session, data) {
  const reply = decodeMenuText(data);
  if (!reply) return false;
  const request = session.pendingPanel.get(31);
  if (!request) return true;
  clearTimeout(request.timer);
  session.pendingPanel.delete(31);
  const {address, amount, text} = reply;
  const open = Boolean(address & 128), editing = Boolean(address & 64);
  const step = open ? 0 : (address >>> 8) & 3;
  if (!open && editing) {
    // A pop-up message. Utility and save state stay as they were underneath.
    const repeat = session.popup === text;
    session.popup = text;
    if (session.saveState) session.savePopup = true;
    if (request.explicit || !repeat) {
      clearTimeout(session.repeatTimer);
      status(spokenMessage(text));
    }
    return true;
  }
  session.popup = null;
  if (step) {
    // Saving: spoken directly, since the preset head is busy while the
    // destination slot differs from the loaded preset.
    const state = {step, slot: amount & 511, category: amount >>> 9, cursor: address >>> 10, name: text};
    const message = describeSave(state, session.saveState, request.explicit);
    session.saveState = state;
    session.savePopup = false;
    session.menuOpen = false;
    session.menuState = null;
    if (message) {
      clearTimeout(session.repeatTimer);
      status(message);
    }
    return true;
  }
  if (session.saveState && !session.savePopup) {
    // The stock firmware's save messages expire within one UI tick (the
    // message setter does not restart the page timer), so polling rarely
    // sees them. The name step is left only by Save, which saves; the slot
    // and category steps are left only by cancelling. The text stands in
    // for the message, so catching it next is not spoken again.
    session.popup = session.saveState.step === 3 ? "Preset saved" : "Save cancelled";
    clearTimeout(session.repeatTimer);
    status(spokenMessage(session.popup));
  }
  session.saveState = null;
  session.savePopup = false;
  let message = "";
  if (!open) {
    if (request.explicit || session.menuOpen) message = "Utility menu closed.";
    session.menuOpen = false;
    session.menuState = null;
  } else {
    const page = menuTables.indexOf(amount) + 1, item = address >>> 8;
    const label = (page && menuPages[page - 1][item]) || "Unrecognized item";
    const value = text.trim() ? spokenValue(text, page, item) : "";
    const state = {page, item, editing, value};
    const previous = session.menuState;
    session.menuOpen = true;
    session.menuState = state;
    const same = previous && previous.page === page && previous.item === item;
    if (!request.explicit && same && previous.editing === editing) {
      // Turning through values speaks only the new value.
      if (previous.value !== value && value) message = value + ".";
    } else {
      message = "Utility, " + label + (value ? ", " + value : "") + (editing ? ", editing." : ".");
    }
  }
  if (message) {
    clearTimeout(session.repeatTimer);
    if (request.explicit) status(message);
    else parameterSpeech(session, message);
  }
  return true;
}
const iconNames = ["Hold icon", "Up or A icon", "Order or B icon", "Random or Record icon",
  "Pattern or Play icon", "Spice icon", "Dice icon", "Bend icon", "Keyboard hold off",
  "Keyboard hold on", "Arpeggiator up", "Arpeggiator order", "Arpeggiator random",
  "Arpeggiator pattern", "Sequence hold or tie", "Sequence A control", "Sequence B control",
  "Sequence record control", "Sequence play or stop control", "Spice selected",
  "Dice selected", "Pitch bend selected"];

function touchedIcons(session, address, amount) {
  const history = ((address >>> 6) << 16) | amount;
  const serial = history >>> 20;
  const previous = session.iconSerial;
  session.iconSerial = serial;
  if (previous === undefined) return "";
  const count = (serial - previous) & 63;
  const labels = [];
  if (count > 4) labels.push("Earlier touches missed");
  for (let i = Math.min(count, 4) - 1; i >= 0; i--) {
    const code = (history >>> (5 * i)) & 31;
    labels.push(iconNames[code] || "Unrecognized icon");
  }
  return labels.length ? labels.join(". ") + "." : "";
}

function requestPanel(session, selector, explicit = false) {
  const pending = session.pendingPanel.get(selector);
  if (pending) {
    pending.explicit ||= explicit;
    if (explicit && (selector === 3 || selector === 5)) pending.refresh = true;
    return;
  }
  const request = {explicit};
  request.timer = setTimeout(() => {
    session.pendingPanel.delete(selector);
    requestPanel(session, selector, request.explicit);
  }, 1800);
  session.pendingPanel.set(selector, request);
  sendSelector(session, selector);
}
function receivePanel(session, data) {
  const words = decodeWords(data);
  if (!words) return false;
  const {address, amount} = words;
  const selector = {62:3, 60:5, 59:6}[address & 63];
  const request = session.pendingPanel.get(selector);
  if (!request) return false;
  clearTimeout(request.timer);
  session.pendingPanel.delete(selector);
  let message;
  if (selector === 3 || selector === 5) {
    const previous = session.lastValues.get(selector);
    session.lastValues.set(selector, amount);
    if (request.explicit || (previous !== undefined && previous !== amount && address !== 126)) {
      message = selector === 3 ? "Tempo, " + (amount / 10) + " BPM."
        : "LFO, " + (amount / 100) + " hertz.";
    }
    if (request.refresh) requestPanel(session, selector, false);
  } else {
    message = touchedIcons(session, address, amount);
  }
  if (message) {
    clearTimeout(session.repeatTimer);
    if (selector === 6) status(message);
    else parameterSpeech(session,message);
  }
  return true;
}
function panelChange(session, cc, value) {
  if (cc === 9) {
    return "Oscillator, " + (engines.get(value) || "unrecognized type, MIDI value " + value) + ".";
  }
  if (cc === 91) requestPanel(session, 3, true);
  if (cc === 93) requestPanel(session, 5, true);
  if (rateControls.has(cc)) requestRates(session, cc);
  return "";
}
function packet(op, payload = []) {
  return [240, 0, 32, 107, 7, 1, serial++ & 127, payload.length, op, ...payload, 247];
}
function microFreak(ports, direction) {
  const matches = [...ports.values()].filter(p => p.state === "connected" && /micro[\s_-]*freak/i.test(p.name));
  if (matches.length !== 1) throw Error("Expected one MicroFreak MIDI " + direction + ". Found " + matches.length + ".");
  return matches[0];
}
async function stop(session, message) {
  if (active !== session) return;
  active = null;
  clearTimeout(session.sendTimer);
  session.outbox.clear();
  clearTimeout(session.headTimer);
  clearTimeout(session.trainingTimer);
  if (session.training || session.trainingRequest === 8) {
    try { session.output.send(packet(75, [77, 70, 9])); } catch {} // Firmware lease also expires.
  }
  element("training").disabled = true;
  element("training").setAttribute("aria-pressed", "false");
  element("lesson").textContent = "";
  for (const request of session.pendingPanel.values()) clearTimeout(request.timer);
  element("lfoHz").disabled = element("tempo").disabled = element("menu").disabled = element("read94").disabled = element("read92").disabled = true;
  clearTimeout(session.rateTimer);
  clearTimeout(session.repeatTimer);
  clearTimeout(session.timer);
  if (session.input) { session.input.onmidimessage = null; session.input.onstatechange = null; }
  if (session.output) session.output.onstatechange = null;
  element("diagnostics").disabled = element("stop").disabled = element("repeat").disabled = true;
  const ports = [session.input, session.output].filter(Boolean);
  await Promise.allSettled(ports.map(p => p.close()));
  status(message);
  element("start").disabled = false;
}
function poll(session) {
  if (active !== session) return;
  session.awaiting = true;
  session.timer = setTimeout(() => {
    if (!session.waitingForFocus) status("Waiting for the MicroFreak. Retrying automatically.");
    session.waitingForFocus = true;
    poll(session);
  }, 1800);
  sendSelector(session, 1);
}
element("start").onclick = async () => {
  element("start").disabled = true;
  const session = {outbox:new Set(), modes:new Map(), parameterMessages:[], quietUntil:0, training:false, replies: 0, changes: 0, pendingPanel: new Map(), lastValues: new Map(), readRates: new Set(), lastRates: new Map()};
  active = session;
  try {
    const access = await navigator.requestMIDIAccess({sysex:true});
    session.input = microFreak(access.inputs, "input");
    session.output = microFreak(access.outputs, "output");
    await session.input.open();
    await session.output.open();
    session.input.onmidimessage = event => {
      if (active !== session) return;
      const data = event.data;
      if (data.length === 2 && (data[0] & 0xf0) === 0xc0) {
        session.quietUntil = Date.now() + settlingMs;
        session.parameterMessages.length = 0;
        if (session.fencedMessages) session.fencedMessages.length = 0;
        session.previewPending = true;
        clearTimeout(session.repeatTimer);
        presetHead(session);
        return;
      }
      if (data.length === 3 && (data[0] & 0xf0) === 0xb0) {
        const message = panelChange(session, data[1], data[2]);
        if (message) {
          clearTimeout(session.repeatTimer);
          parameterSpeech(session,message);
        }
        return;
      }
      if (receiveState(session,decodeWords(data)) || receiveTraining(session, data) || receiveMenu(session, data) || receivePanel(session, data) || !session.awaiting) return;
      const current = decodeFocus(event.data);
      if (!current) return;
      clearTimeout(session.timer);
      session.awaiting = false;
      if (session.waitingForFocus) status("Matrix speech resumed.");
      session.waitingForFocus = false;
      const previous = session.previous;
      session.previous = current;
      session.replies++;
      if (session.replies === 1) element("training").disabled = false;
      presetHead(session);
      if (!session.trainingRequest) trainingCommand(session, 10);
      const message = describe(current, previous);
      if (message) {
        if (previous) session.changes++;
        clearTimeout(session.repeatTimer);
        parameterSpeech(session,message);
      }
      element("diagnostics").disabled = false;
      element("repeat").disabled = false;
      session.timer = setTimeout(() => poll(session), 180);
      requestRates(session);
      if (session.replies === 1) {
        for (let i=0;i<modeControls.length;i++) sendSelector(session,18+i);
      } else {
        const first = ((session.replies-2) * 4) % modeControls.length;
        for (let i=first;i<first+4;i++) sendSelector(session,18+i);
      }
      for (const selector of [31, 6, 3, 5]) {
        if (active === session) requestPanel(session, selector);
      }
    };
    session.input.onstatechange = session.output.onstatechange = () => {
      if ([session.input, session.output].some(p => p.state === "disconnected"))
        stop(session, "MicroFreak disconnected.");
    };
    element("lfoHz").disabled = element("tempo").disabled = element("menu").disabled = element("read94").disabled = element("read92").disabled = false;
    element("stop").disabled = false;
    status("Waiting for matrix focus.");
    poll(session);
  } catch (e) { await stop(session, e.message); }
};
for (const cc of rateControls.keys()) {
  element("read" + cc).onclick = () => { if (active) requestRates(active, cc); };
}
element("lfoHz").onclick = () => { if (active) requestPanel(active, 5, true); };
element("tempo").onclick = () => { if (active) requestPanel(active, 3, true); };
element("menu").onclick = () => { if (active) requestPanel(active, 31, true); };
element("diagnostics").onclick = () => {
  if (active) status("Focus replies received: " + active.replies + ". Changes since the first reply: " + active.changes + ".");
};
element("repeat").onclick = () => {
  const session = active;
  if (session?.previous) {
    clearTimeout(session.repeatTimer);
    status("");
    session.repeatTimer = setTimeout(() => status(describe(session.previous, null)), 40);
  }
};
element("stop").onclick = () => { if (active) stop(active, "Matrix speech stopped."); };

function trainingCommand(session, selector) {
  clearTimeout(session.trainingTimer);
  session.trainingRequest = selector;
  session.trainingTimer = setTimeout(() => {
    // Read the actual state before issuing another toggle or draining more events.
    if (active === session) trainingCommand(session, 7);
  }, 1500);
  sendSelector(session, selector);
}

function receiveTraining(session, data) {
  const words = decodeWords(data);
  if (!words || (words.address & 63) !== 58) return false;
  const selector = 7 + (words.address >>> 6);
  if (selector !== session.trainingRequest) return true;
  clearTimeout(session.trainingTimer);
  session.trainingRequest = 0;
  const previous = session.training;
  session.training = Boolean(words.amount & 0x8000);
  const button = element("training");
  button.disabled = false;
  button.setAttribute("aria-pressed", String(session.training));
  if (selector === 8 || selector === 9 || previous !== session.training) {
    session.lastLesson = "";
    element("lesson").textContent = session.training
      ? "Training on. Tap Shift twice to leave."
      : selector === 8 ? "Release the held controls and try Training mode again." : "Training off.";
  }
  if (words.amount & 0x4000) {
    const code = words.amount & 0x3fff;
    if (code === 0x3fff) {
      // The synth's event queue overflowed, normally during a long sweep of
      // one control. Silent at the user's request (December 14, 2026).
    } else if (code & 0x2000) {
      modeResult(session,code & 255,(code >>> 8) & 15,true);
    } else if (session.training) {
      // Speak a control once while it keeps moving: the same lesson again is
      // dropped until another lesson comes or the control rests for a moment.
      const text = lessonText(code,session), now = Date.now();
      const moving = text === session.lastLesson && now - session.lastLessonAt < lessonRepeatMs;
      session.lastLesson = text;
      session.lastLessonAt = now;
      if (!moving) {
        session.lessonParity = !session.lessonParity;
        element("lesson").textContent = text + (session.lessonParity ? "\u00a0" : "");
      }
    }
    trainingCommand(session, 10);
  } else if (selector === 8 && session.training) {
    trainingCommand(session, 10);
  }
  return true;
}

element("training").onclick = () => {
  if (!active || active.trainingRequest === 8 || active.trainingRequest === 9) return;
  trainingCommand(active, active.training ? 9 : 8);
};
window.addEventListener("pagehide", () => { if (active) stop(active, "Matrix speech stopped."); });
