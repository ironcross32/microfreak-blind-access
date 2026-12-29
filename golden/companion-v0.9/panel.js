"use strict";

// Firmware 5.0.0.2084. Control IDs pack the stock group and index into one byte.
const modeControls = [8, 16, 25, 32, 33, 37, 40, 43, 48, 56, 57, 0];
const modeLabels = new Map([
  [8, ["Filter", "low pass", "band pass", "high pass"]],
  [16, ["Cycling envelope", "envelope", "run", "loop"]],
  [25, ["Keyboard octave", "minus three", "minus two", "minus one", "zero", "plus one", "plus two", "plus three"]],
  [32, ["Arp Seq", "off", "arpeggiator", "sequencer", "step recording", "sequencer"]],
  [33, ["Arpeggiator range", "one octave", "two octaves", "three octaves", "four octaves"]],
  [37, ["Arp or sequencer rate", "free", "synced"]],
  [40, ["LFO waveform", "sine", "triangle", "sawtooth", "square", "sample and hold", "smoothed sample and hold"]],
  [43, ["LFO rate", "free", "synced"]],
  [48, ["Envelope amp modulation", "off", "on"]],
  [56, ["Paraphony", "off", "on"]],
  [57, ["Panel", "off", "on"]]
]);

// Engine display rows at 080624f4, in stock enumeration order.
const oscillatorControls = [
  null, ["Basic Waves","morph","symmetry","sub oscillator"], ["Super Wave","wave","detune","volume"],
  ["Wavetable","table","position","chorus"], ["Harmo","content","sculpting","chorus"],
  ["Karplus Strong","bow","position","decay"], ["Virtual Analog","detune","shape","wave"],
  ["Waveshaper","wave","amount","asymmetry"], ["Two Operator FM","ratio","amount","feedback"],
  ["Formant","interval","formant","shape"], ["Chords","chord type","inversion or transposition","waveform"],
  ["Speech","type","timbre","word"], ["Modal","inharmonicity","timbre","decay"],
  ["Noise","type","rate","balance"], ["Vocoder","wave","shift","bandwidth"],
  ["Bass","saturation","fold","noise"], ["Saw X","saw modulation","shape","noise"],
  ["Harm","spread","rectification","noise"], ["User Wavetable","table","position","bit depth"],
  ["Sample","start","length","loop"], ["Scan Grains","scan","density","chaos"],
  ["Cloud Grains","start","density","chaos"], ["Hit Grains","start","density","shape"]
];

const lessons = new Map([
  [0, ["Oscillator type", "Selects the synthesis engine.", "Browses samples with the Sample and granular engines."]],
  [8, ["Filter type", "Cycles between low pass, band pass and high pass."]],
  [9, ["Filter cutoff", "Sets the filter cutoff frequency."]],
  [10, ["Filter resonance", "Emphasizes frequencies near cutoff."]],
  [16, ["Cycling envelope mode", "Selects envelope, run or loop."]],
  [17, ["Rise", "Sets the cycling envelope rise time.", "Changes the rise curve."]],
  [19, ["Fall", "Sets the cycling envelope fall time.", "Changes the fall curve."]],
  [20, ["Hold and Sustain", "Sets hold time in looping modes or sustain level in envelope mode."]],
  [22, ["Cycling envelope amount", "Sets the strength of cycling-envelope modulation."]],
  [24, ["Glide", "Sets how pitch travels between notes."]],
  [32, ["Arp Seq", "Enables or disables the current arpeggiator or sequencer.", "Switches between arpeggiator and sequencer."]],
  [37, ["Arp rate press", "Switches between free tempo and synced subdivisions.", "Activates swing according to the panel manual."]],
  [40, ["LFO shape", "Selects one of six modulation waveforms."]],
  [42, ["LFO rate turn", "Sets frequency in hertz when free or a musical subdivision when synced."]],
  [43, ["LFO rate press", "Switches between hertz and synced subdivisions."]],
  [48, ["Amp Mod", "Switches amplitude control between the envelope and keyboard gate."]],
  [49, ["Attack", "Sets how long the envelope takes to rise."]],
  [50, ["Decay and Release", "Sets the decay time and the release time after you lift a key."]],
  [51, ["Sustain", "Sets the envelope level while a key is held."]],
  [53, ["Filter amount", "Sets the depth and direction of envelope modulation of filter cutoff."]],
  [56, ["Paraphony", "Switches between single-note and paraphonic playing. Hold it and play a chord to memorize that chord.", "Engages unison. Release Shift, keep Paraphony held and turn Preset to adjust spread."]],
  [57, ["Panel", "Loads the physical knob positions into the current sound."]],
  [60, ["Master volume", "Adjusts the instrument output level."]],
  [64, ["Preset turn", "Browses sounds. In Utility it moves through items or edits the selected value.", "While naming a preset, jumps between character groups."]],
  [65, ["Preset press", "Confirms a selection. In Utility it opens or edits the selected item. Three presses initialize the current sound."]],
  [66, ["Save", "Opens preset saving. Holding it quick-saves."]],
  [67, ["Utility", "Opens or leaves the settings menu. Turn and press Preset to navigate."]],
  [68, ["Shift", "Hold for alternate controls. Tap twice on its own to toggle training."]],
  [72, ["Matrix turn", "Selects a source and destination, or edits depth after a click."]],
  [73, ["Matrix press", "Switches between selecting a route and editing depth. Hold to clear its depth.", "Hold the encoder down to clear all modulation routes."]],
  [141, ["Spice", "Assigns the right strip to vary the pattern."]],
  [142, ["Dice", "Assigns the right strip to roll variations of the pattern."]],
  [143, ["Bend", "Returns the right strip to pitch bend."]],
  [150, ["Right touch strip", "Bends pitch or controls Spice or Dice, depending on the selected icon."]],
  [151, ["Keyboard", "Plays notes and responds to finger pressure.", "Transposes the arpeggio or sequence when active."]]
]);

function lessonText(code, session) {
  const id = code & 255, shifted = !!(code & 256), mode = (code >> 9) & 3;
  const seq = mode >= 2;
  let lesson = lessons.get(id);
  if ([1,3,5].includes(id)) {
    const index = (id + 1) / 2;
    const row = oscillatorControls[session.modes.get(0)];
    lesson = [["Wave","Timbre","Shape"][index-1], row ? "Controls " + row[index] + " on " + row[0] + "." : "Its function depends on the synthesis engine.",
      "Reverses the encoder speed selected in Utility."];
  } else if (id === 25) {
    const direction = (code >> 11 & 3) === 2 ? "down" : (code >> 11 & 3) === 3 ? "up" : "select";
    lesson = ["Octave " + direction, "Shifts the keyboard playing range by an octave."];
  } else if (id === 33) {
    lesson = ["Oct Mod", seq ? "Selects a sequencer modulation track. In arp mode it sets the octave range." :
      "Selects the arpeggiator octave range. In sequencer mode it selects a modulation track.", "No separate Shift binding here."];
  } else if (id === 35) {
    lesson = ["Arp rate turn", mode === 3 ? "Selects the step in step recording." : "Sets tempo when free or the subdivision when synced.",
      mode === 3 ? "Changes the sequence length in step recording." : "Adjusts swing."];
  } else if (id >= 74 && id <= 76) {
    lesson = ["Assign " + (id-73), "Hold and move a control to assign it as a matrix destination."];
  } else if (id === 150) {
    const selected = ["Spice. Adjusts pattern variation.", "Dice. Rolls a pattern variation.", "Pitch bend. Slides the pitch."][(code >>> 11) & 3];
    lesson = ["Right touch strip", (selected || "Controls the selected strip function.") + " Use the last three icons to change its function."];
  } else if (id >= 136 && id <= 140) {
    const n = id-136;
    const names = seq ? ["Hold or Tie","Sequence A","Sequence B","Record","Play or Stop"] :
      ["Hold","Arp Up","Arp Order","Arp Random","Arp Pattern"];
    const descriptions = seq ? ["Holds notes or enters a tie while step recording.","Selects sequence A.","Selects sequence B.","Enters recording.","Starts or stops playback."] :
      ["Latches the keys you play.","Plays the notes in ascending order.","Plays notes in the order entered.","Chooses notes randomly.","Creates a repeating arpeggio pattern."];
    lesson = [names[n], descriptions[n]];
    if (n === 1 || n === 2) lesson.push(seq ? "Reloads this sequence from its saved pattern." : "Copies the arpeggio into sequence " + (n === 1 ? "A." : "B."));
  }
  if (!lesson) return "Panel control " + id + ". Function unverified.";
  if (id === 68) return lesson[0] + ". " + lesson[1];
  return (shifted ? "Shift, " : "") + lesson[0] + ". " +
    (shifted ? lesson[2] || "No Shift binding verified for this gesture." : lesson[1]);
}

function sendSelector(session, selector) {
  if (active !== session) return;
  session.outbox.add(selector);
  if (session.sendTimer) return;
  function sendNext() {
    session.sendTimer = null;
    if (active !== session || !session.outbox.size) return;
    const next = session.outbox.values().next().value;
    session.outbox.delete(next);
    try { session.output.send(packet(75, [77, 70, next])); }
    catch (e) { stop(session, e.message); return; }
    session.sendTimer = setTimeout(sendNext, 8);
  }
  sendNext();
}

function modeResult(session, id, value, pressed) {
  const previous = session.modes.get(id);
  session.modes.set(id,value);
  const labels = modeLabels.get(id);
  if (!labels || (!pressed && (previous === value || previous === undefined))) return;
  if (id === 33 && session.modes.get(32) >= 2) {
    if (pressed) parameterSpeech(session, "Sequencer modulation track selection.");
    return;
  }
  parameterSpeech(session, labels[0] + ", " + (labels[value+1] || "state " + value) + ".");
}

const settlingMs = 3000;
const lessonRepeatMs = 2000; // a resting control is spoken again after this
function presetHead(session) {
  if (session.headPending) return;
  session.headPending = true;
  session.fencedMessages = session.parameterMessages.splice(0);
  session.headTimer = setTimeout(() => {
    // A lost preset check cannot vouch for speech from the old slot.
    session.headPending = false;
    session.fencedMessages.length = 0;
    session.parameterMessages.length = 0;
    presetHead(session);
  },1800);
  sendSelector(session,11);
}
function parameterSpeech(session, message) {
  if (Date.now() < session.quietUntil || session.training) return;
  session.parameterMessages.push(message);
  presetHead(session);
}
function receiveState(session, words) {
  if (!words) return false;
  const tag = words.address & 63;
  if (tag === 56) {
    const index = words.address >>> 6;
    if (index === 14 || index === 15) receiveRate(session,index,words.amount);
    else if (modeControls[index] !== undefined) modeResult(session,modeControls[index],words.amount,false);
    return true;
  }
  if (tag < 48 || tag > 54) return false;
  const slot = (words.address >>> 6) & 511;
  const busy = !!(words.address & 0x8000);
  if (tag === 48) {
    if (!session.headPending) return true;
    session.headPending = false;
    clearTimeout(session.headTimer);
    const changed = session.slot !== slot;
    if (changed || busy || session.previewPending) {
      session.quietUntil = Date.now() + settlingMs;
      session.parameterMessages.length = 0;
      session.fencedMessages.length = 0;
      clearTimeout(session.repeatTimer);
    }
    session.previewPending = busy;
    if (!busy && changed) {
      session.slot = slot;
      session.nameWords = new Array(7).fill(null);
    }
    if (!busy && session.nameWords) {
      session.nameWords[0] = words.amount;
      for (let i=1;i<7;i++) if (session.nameWords[i] === null) sendSelector(session,11+i);
    }
    if (!busy && Date.now() >= session.quietUntil && !session.training) {
      if (session.fencedMessages.length) status(session.fencedMessages.join(" "));
    }
    if (session.parameterMessages.length) presetHead(session);
  } else if (!busy && !session.previewPending && session.slot === slot && session.nameWords) {
    session.nameWords[tag-48] = words.amount;
    if (session.nameWords.every(word => word !== null)) {
      const bytes = session.nameWords.flatMap(word => [word & 255, word >>> 8]);
      const name = String.fromCharCode(...bytes).split("\0")[0].replace(/[^ -~]/g," ").trim();
      status("Preset " + (slot+1) + (name ? ", " + name : "") + ".");
      session.nameWords = null;
    }
  }
  return true;
}
