// The player's Web Audio graph (boost, night mode, voice boost, delay). Built only when one of
// them is first used: an element's sound can be routed through Web Audio only once, for good.
// All processing runs in the browser's native audio nodes.
import { useEffect, useRef } from "react";
import { graphTopology, masterGain, needsGraph, usableDelay, type SoundSettings } from "./sound";

interface Graph {
  ctx: AudioContext;
  sources: Map<HTMLMediaElement, MediaElementAudioSourceNode>;
  /** Holds the element's own sound back (the separate sound file is delayed by the sync). */
  delay: DelayNode;
  mix: GainNode;
  voice: BiquadFilterNode;
  night: DynamicsCompressorNode;
  gain: GainNode;
}

function build(): Graph {
  const ctx = new AudioContext({ latencyHint: "playback" });
  // Every channel the output device has: 5.1 / 7.1 reach the speakers as they are.
  const out = ctx.destination;
  if (out.maxChannelCount > 0) out.channelCount = out.maxChannelCount;
  out.channelInterpretation = "speakers";
  const delay = ctx.createDelay(2.5);
  const mix = ctx.createGain();
  const voice = ctx.createBiquadFilter();
  voice.type = "peaking";
  voice.frequency.value = 2500;
  voice.Q.value = 1;
  voice.gain.value = 6;
  // A compressor is limited to two channels by the Web Audio spec: night mode mixes to stereo.
  const night = ctx.createDynamicsCompressor();
  night.threshold.value = -30;
  night.knee.value = 20;
  night.ratio.value = 6;
  night.attack.value = 0.005;
  night.release.value = 0.25;
  const gain = ctx.createGain();
  for (const n of [delay, mix, voice, gain]) {
    n.channelCountMode = "max";
    n.channelInterpretation = "speakers";
  }
  return { ctx, sources: new Map(), delay, mix, voice, night, gain };
}

/** Drops all of a node's outgoing connections (a no-op without any). */
const disconnect = (n: AudioNode) => n.disconnect();

/** Connects only the nodes in use: elements → [delay] → mix → [voice] → [night] → gain → speakers. */
function wire(g: Graph, main: HTMLMediaElement, side: HTMLMediaElement | null, s: SoundSettings) {
  for (const n of [...g.sources.values(), g.delay, g.mix, g.voice, g.night, g.gain]) disconnect(n);
  const mainSrc = g.sources.get(main);
  if (mainSrc) {
    if (!side && usableDelay(s.delayMs, false) > 0) mainSrc.connect(g.delay).connect(g.mix);
    else mainSrc.connect(g.mix);
  }
  if (side) g.sources.get(side)?.connect(g.mix);
  let tail: AudioNode = g.mix;
  if (s.voice) tail = tail.connect(g.voice);
  if (s.night) tail = tail.connect(g.night);
  tail.connect(g.gain).connect(g.ctx.destination);
}

/** How fast a changed boost or delay is reached (s): a short glide instead of a click. */
const GLIDE_S = 0.03;

/** Sets the boost and the delay on the connected nodes, gliding from where they are. */
function setAmounts(g: Graph, s: SoundSettings, at: "now" | "glide") {
  const gain = masterGain(s);
  const delay = usableDelay(s.delayMs, false) / 1000;
  if (at === "now") {
    g.gain.gain.value = gain;
    g.delay.delayTime.value = delay;
    return;
  }
  const now = g.ctx.currentTime;
  for (const [param, value] of [
    [g.gain.gain, gain],
    [g.delay.delayTime, delay],
  ] as const) {
    param.cancelScheduledValues(now);
    param.setTargetAtTime(value, now, GLIDE_S);
  }
}

/**
 * Routes `main` (the video or sound element) and `side` (the separate sound file, when one plays)
 * through the graph once any feature needs it. `side` is null while the element's own sound plays.
 */
export function useAudioGraph(main: HTMLMediaElement | null, side: HTMLMediaElement | null, s: SoundSettings) {
  const graph = useRef<Graph | null>(null);
  const wanted = needsGraph(s, side !== null);
  const topology = graphTopology(s, side !== null);
  const settings = useRef(s);
  settings.current = s;
  // Building and rewiring: only when an element or the set of nodes in use changes.
  useEffect(() => {
    if (!main) return;
    if (!graph.current && !wanted) return;
    const g = (graph.current ??= build());
    for (const el of [main, side]) {
      if (el && !g.sources.has(el)) g.sources.set(el, g.ctx.createMediaElementSource(el));
    }
    // A sound file that was replaced no longer feeds the graph.
    for (const [el, src] of g.sources) {
      if (el !== main && el !== side) {
        disconnect(src);
        g.sources.delete(el);
      }
    }
    setAmounts(g, settings.current, "now");
    wire(g, main, side, settings.current);
    // A context made outside a click or key press may start suspended: playing wakes it.
    const wake = () => {
      if (g.ctx.state === "suspended") g.ctx.resume().catch((e) => console.error("resuming the audio context failed", e));
    };
    wake();
    main.addEventListener("play", wake);
    return () => main.removeEventListener("play", wake);
  }, [main, side, wanted, topology]);
  // Boost and delay amounts: set on the nodes in place while a slider is dragged.
  const gain = masterGain(s);
  const delayMs = usableDelay(s.delayMs, false);
  useEffect(() => {
    const g = graph.current;
    if (g) setAmounts(g, settings.current, "glide");
  }, [gain, delayMs]);
  useEffect(
    () => () => {
      const g = graph.current;
      graph.current = null;
      g?.ctx.close().catch((e) => console.error("closing the audio context failed", e));
    },
    [],
  );
}
