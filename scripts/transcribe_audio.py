#!/usr/bin/env python3
"""
Local AI audio-to-notes transcriber for Cuerdas.
Pipeline:
  1. Decode & optionally trim any audio/video file via ffmpeg -> 44.1kHz stereo WAV.
  2. Track musical pulse & dynamic beat grid via librosa (handling rubato and leading silence).
  3. Separate stems with Demucs htdemucs_6s (guitar, bass, piano, drums, vocals, other)
     using Apple Silicon MPS GPU when available (or skip separation for solo recordings).
  4. Transcribe melodic stems using Spotify Basic Pitch (ONNX Runtime) with instrument
     pitch bounds, polyphony-aware settings, sustain-fragment merging, and overtone
     ghost filtering; transcribe drums using multiband transient onset analysis.
  5. Map all notes onto beat-synchronous coordinates (start_beat, end_beat) and emit
     local beat timestamps so rubato recordings stay locked to the musical grid.
  6. Write structured JSON to --output while streaming PROGRESS lines to stderr.
"""

import argparse
import json
import os

os.environ.setdefault("PYTORCH_ENABLE_MPS_FALLBACK", "1")
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np


def emit(progress: float, message: str) -> None:
    p = max(0.0, min(1.0, float(progress)))
    sys.stderr.write(f"PROGRESS {p:.3f} {message}\n")
    sys.stderr.flush()


def find_ffmpeg() -> str:
    for cand in (shutil.which("ffmpeg"), "/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"):
        if cand and os.path.exists(cand):
            return cand
    raise RuntimeError("No se encontró 'ffmpeg'. Instálalo con: brew install ffmpeg")


def decode_audio(input_path: str, out_wav: str, start: float, duration: float) -> float:
    ffmpeg = find_ffmpeg()
    abs_in = os.path.abspath(input_path)
    cmd = [ffmpeg, "-y", "-hide_banner", "-loglevel", "error"]
    if start > 0:
        cmd += ["-ss", f"{start:.3f}"]
    cmd += ["-i", f"file:{abs_in}"]
    if duration > 0:
        cmd += ["-t", f"{duration:.3f}"]
    cmd += ["-ac", "2", "-ar", "44100", "-sample_fmt", "s16", out_wav]
    res = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg falló al decodificar el audio: {res.stderr.strip()}")
    import soundfile as sf

    info = sf.info(out_wav)
    if info.frames < 441:
        raise RuntimeError("El fragmento de audio está vacío o fuera de la duración del archivo.")
    return float(info.duration)


def analyze_beats(wav_path: str, manual_bpm: float) -> tuple[float, list[float]]:
    """
    Detect median BPM and beat timestamps (seconds) across the full decoded track.
    Returns (bpm, beat_times). If manual_bpm > 20, returns (manual_bpm, []).
    """
    if manual_bpm > 20.0:
        return round(float(manual_bpm), 1), []

    import librosa

    y, sr = librosa.load(wav_path, sr=22050, mono=True)
    y = np.nan_to_num(y, nan=0.0, posinf=0.0, neginf=0.0)
    if len(y) < 2048 or float(np.max(np.abs(y))) < 1e-5:
        return 120.0, []

    onset_env = librosa.onset.onset_strength(y=y, sr=sr)
    tempo, beat_frames = librosa.beat.beat_track(onset_envelope=onset_env, sr=sr)
    if isinstance(tempo, np.ndarray):
        tempo = float(tempo.flat[0]) if tempo.size > 0 else 120.0
    else:
        tempo = float(tempo)

    beat_times = librosa.frames_to_time(beat_frames, sr=sr).astype(float).tolist()

    # Use median inter-beat interval when available (more robust than global histogram)
    if len(beat_times) >= 4:
        ibis = np.diff(np.array(beat_times, dtype=float))
        valid = ibis[(ibis > 0.22) & (ibis < 1.5)]
        if valid.size >= 3:
            med_ibi = float(np.median(valid))
            tempo = 60.0 / med_ibi

    if not np.isfinite(tempo) or tempo <= 0:
        tempo = 120.0

    # Fold extreme half/double-time detections into natural musical range
    if tempo < 62.0:
        tempo *= 2.0
        # Subdivide beat_times by inserting midpoints
        if len(beat_times) >= 2:
            sub = []
            for a, b in zip(beat_times[:-1], beat_times[1:]):
                sub.append(a)
                sub.append(0.5 * (a + b))
            sub.append(beat_times[-1])
            beat_times = sub
    elif tempo > 190.0:
        tempo /= 2.0
        if len(beat_times) >= 4:
            beat_times = beat_times[::2]

    return round(tempo, 1), beat_times


def separate_stems(wav_path: str, work_dir: str) -> dict[str, str]:
    import soundfile as sf
    import torch
    from demucs.apply import apply_model
    from demucs.pretrained import get_model

    emit(0.14, "Cargando modelo Demucs (htdemucs_6s)...")
    model = get_model("htdemucs_6s")
    model.eval()

    device = torch.device("mps" if torch.backends.mps.is_available() else "cpu")
    model.to(device)
    dev_label = "GPU Apple Silicon (MPS)" if device.type == "mps" else "CPU"
    emit(0.22, f"Separando 6 instrumentos con Demucs en {dev_label}...")

    data, sr = sf.read(wav_path, dtype="float32", always_2d=True)
    data = np.nan_to_num(data, nan=0.0, posinf=0.0, neginf=0.0)
    if data.shape[0] < 64:
        raise RuntimeError("El audio es demasiado corto para separar instrumentos con Demucs.")
    # data shape: (samples, channels) -> (channels, samples)
    wav = torch.from_numpy(data.T)
    if wav.shape[0] == 1:
        wav = wav.repeat(2, 1)
    elif wav.shape[0] > 2:
        wav = wav[:2]

    if sr != model.samplerate:
        import torchaudio

        wav = torchaudio.functional.resample(wav, sr, model.samplerate)
        sr = model.samplerate

    ref = wav.mean(0)
    mean = ref.mean()
    std = ref.std(unbiased=False) + 1e-8
    wav_norm = (wav - mean) / std

    try:
        with torch.no_grad():
            sources = apply_model(
                model,
                wav_norm.unsqueeze(0).to(device),
                shifts=1,
                split=True,
                overlap=0.25,
                progress=False,
            )[0]
    except RuntimeError:
        if device.type != "mps":
            raise
        # Fallback to CPU if MPS hits an unsupported op on any macOS version
        if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
            torch.mps.empty_cache()
        emit(0.28, "Reintentando separación Demucs en CPU...")
        model.to("cpu")
        with torch.no_grad():
            sources = apply_model(
                model,
                wav_norm.unsqueeze(0),
                shifts=1,
                split=True,
                overlap=0.25,
                progress=False,
            )[0]

    sources = sources.cpu() * std + mean
    stem_dir = Path(work_dir) / "stems"
    stem_dir.mkdir(parents=True, exist_ok=True)
    out_paths: dict[str, str] = {}
    for idx, name in enumerate(model.sources):
        p = stem_dir / f"{name}.wav"
        arr = sources[idx].numpy().T
        sf.write(str(p), arr, sr)
        out_paths[name] = str(p)
    return out_paths


# Pitch ranges (min_hz, max_hz, min_midi, max_midi, use_melodia_trick) per melodic stem.
# melodia_trick helps monophonic lines (vocals/bass) but causes false sustain fragments
# and harmonic ghosts on polyphonic piano & guitar chords.
STEM_CONFIG = {
    "guitar": (70.0, 1400.0, 36, 88, False),
    "bass": (32.0, 420.0, 28, 67, True),
    "piano": (27.5, 4186.0, 21, 108, False),
    "vocals": (110.0, 1175.0, 45, 86, True),
    "other": (55.0, 2400.0, 33, 98, False),
}


def clean_melodic_notes(raw: list[tuple[float, float, int, float]], stem: str) -> list[dict]:
    """
    Clean raw Basic Pitch note detections:
      1. Merge contiguous same-pitch fragments (Basic Pitch often splits one held piano/guitar
         note into a short attack transient + decaying sustain tail with 0ms gap).
      2. Remove weak harmonic overtone ghosts (+12 octave, +19 twelfth, +24 two octaves)
         triggered simultaneously by a loud fundamental note.
      3. Drop very short low-confidence micro-glitches.
    """
    if not raw:
        return []

    # Step 1: Merge contiguous same-pitch sustain splits
    by_pitch: dict[int, list[list[float]]] = {}
    for s, e, p, a in raw:
        by_pitch.setdefault(p, []).append([s, e, float(p), a])

    merged: list[list[float]] = []
    gap_tol = 0.055 if stem == "piano" else 0.040
    for p, lst in by_pitch.items():
        lst.sort(key=lambda x: x[0])
        out: list[list[float]] = []
        for n in lst:
            if out:
                prev = out[-1]
                gap = n[0] - prev[1]
                prev_dur = prev[1] - prev[0]
                # Merge if touching/overlapping and NOT a distinctly louder intentional re-strike
                is_decay_tail = n[3] <= prev[3] * 1.08
                is_attack_split = prev_dur < 0.195 and n[3] <= prev[3] * 1.45
                if gap <= gap_tol and (is_decay_tail or is_attack_split):
                    prev[1] = max(prev[1], n[1])
                    prev[3] = max(prev[3], n[3])
                    continue
            out.append(n)
        merged.extend(out)

    merged.sort(key=lambda x: (x[0], x[2]))

    # Step 2: Filter weak simultaneous overtone ghosts (+12, +19, +24 semitones)
    filtered: list[list[float]] = []
    for i, n in enumerate(merged):
        s, e, p, a = n[0], n[1], int(n[2]), n[3]
        dur = e - s
        if dur < 0.060 and a < 0.44:
            continue

        is_ghost = False
        # Only scan nearby notes within +-0.05s
        for j in range(i - 1, -1, -1):
            other = merged[j]
            if s - other[0] > 0.050:
                break
            diff = p - int(other[2])
            if diff in (12, 19, 24) and a < other[3] * 0.58 and dur < 0.40:
                is_ghost = True
                break
        if not is_ghost:
            for j in range(i + 1, len(merged)):
                other = merged[j]
                if other[0] - s > 0.050:
                    break
                diff = p - int(other[2])
                if diff in (12, 19, 24) and a < other[3] * 0.58 and dur < 0.40:
                    is_ghost = True
                    break
        if not is_ghost:
            filtered.append(n)

    # Step 3: Format with calibrated MIDI velocities
    notes = []
    for s, e, p_f, amp in filtered:
        p = int(p_f)
        vel = int(max(35, min(125, round(45.0 + amp * 82.0))))
        notes.append({
            "start": round(s, 4),
            "end": round(e, 4),
            "pitch": p,
            "vel": vel,
        })
    notes.sort(key=lambda n: (n["start"], n["pitch"]))
    return notes


def transcribe_melodic(wav_path: str, stem: str, sensitivity: float) -> list[dict]:
    from basic_pitch import ICASSP_2022_MODEL_PATH
    from basic_pitch.inference import predict

    # Pick ONNX model explicitly when present so TensorFlow isn't required
    model_path = Path(str(ICASSP_2022_MODEL_PATH))
    onnx_candidate = model_path.with_suffix(".onnx")
    if onnx_candidate.exists():
        model_path = onnx_candidate
    elif model_path.is_dir():
        found = list(model_path.parent.glob("*.onnx"))
        if found:
            model_path = found[0]

    sens = max(0.05, min(0.95, float(sensitivity)))
    # Higher sensitivity -> lower thresholds (more notes detected)
    onset_thresh = 0.78 - sens * 0.45  # ~0.35 .. 0.76 (0.53 at default 0.55)
    frame_thresh = 0.54 - sens * 0.36  # ~0.20 .. 0.52 (0.34 at default 0.55)
    min_note_ms = 92.0 - sens * 44.0   # ~50ms .. 90ms (68ms at default 0.55)

    min_hz, max_hz, min_midi, max_midi, use_melodia = STEM_CONFIG.get(
        stem, (55.0, 2400.0, 33, 98, False)
    )

    _, _, note_events = predict(
        wav_path,
        model_or_model_path=str(model_path),
        onset_threshold=onset_thresh,
        frame_threshold=frame_thresh,
        minimum_note_length=min_note_ms,
        minimum_frequency=min_hz,
        maximum_frequency=max_hz,
        melodia_trick=use_melodia,
    )

    raw = []
    for ev in note_events:
        start_s, end_s, pitch_f, amp = float(ev[0]), float(ev[1]), float(ev[2]), float(ev[3])
        if not (np.isfinite(start_s) and np.isfinite(end_s) and np.isfinite(pitch_f) and np.isfinite(amp)):
            continue
        pitch = int(round(pitch_f))
        if pitch < min_midi or pitch > max_midi or end_s <= start_s:
            continue
        raw.append((start_s, end_s, pitch, float(np.clip(amp, 0.0, 1.0))))

    return clean_melodic_notes(raw, stem)


def transcribe_drums(wav_path: str, sensitivity: float) -> list[dict]:
    import librosa
    from scipy.signal import butter, sosfiltfilt

    y, sr = librosa.load(wav_path, sr=22050, mono=True)
    y = np.nan_to_num(y, nan=0.0, posinf=0.0, neginf=0.0)
    if len(y) < 1024 or float(np.max(np.abs(y))) < 1e-4:
        return []

    sens = max(0.05, min(0.95, float(sensitivity)))
    delta_base = 0.24 - sens * 0.16  # 0.08 .. 0.23

    def bandpass(sig: np.ndarray, lo: float, hi: float) -> np.ndarray:
        nyq = sr * 0.5
        sos = butter(4, [max(10.0, lo) / nyq, min(nyq - 50.0, hi) / nyq], btype="bandpass", output="sos")
        return sosfiltfilt(sos, sig)

    bands = [
        ("kick", 32.0, 140.0, 36, 1.0),
        ("snare", 180.0, 2400.0, 38, 1.15),
        ("hihat", 5200.0, 10500.0, 42, 0.95),
    ]
    notes = []
    hop = 256
    for name, lo, hi, midi, mult in bands:
        filtered = bandpass(y, lo, hi)
        env = librosa.onset.onset_strength(y=filtered, sr=sr, hop_length=hop)
        max_env = float(np.max(env)) if env.size > 0 else 0.0
        if env.size == 0 or not np.isfinite(max_env) or max_env < 1e-4:
            continue
        env_norm = env / (max_env + 1e-8)
        frames = librosa.onset.onset_detect(
            onset_envelope=env_norm,
            sr=sr,
            hop_length=hop,
            backtrack=False,
            delta=delta_base * mult,
            wait=int(sr * 0.065 / hop),
        )
        times = librosa.frames_to_time(frames, sr=sr, hop_length=hop)
        for fr, t in zip(frames, times):
            fr_idx = min(int(fr), len(env_norm) - 1)
            strength = float(env_norm[fr_idx])
            if strength < (0.28 - sens * 0.14):
                continue
            drum_midi = midi
            if name == "hihat" and strength > 0.85:
                # Only classify as Crash Cymbal if the high-band tail energy is genuinely strong & sustained
                s_idx = int(float(t) * sr)
                tail = filtered[s_idx : min(len(filtered), s_idx + int(0.18 * sr))]
                tail_rms = float(np.sqrt(np.mean(tail * tail))) if len(tail) > 64 else 0.0
                if tail_rms > 0.06:
                    drum_midi = 49
            vel = int(max(55, min(127, round(55.0 + strength * 72.0))))
            notes.append({
                "start": round(float(t), 4),
                "end": round(float(t) + 0.09, 4),
                "pitch": drum_midi,
                "vel": vel,
            })

    notes.sort(key=lambda n: (n["start"], n["pitch"]))
    return notes


def attach_beat_positions(
    tracks_out: list[dict],
    bpm: float,
    beat_times: list[float],
    dur_sec: float,
) -> list[float]:
    """
    Build a clean, leading-silence-trimmed beat grid and attach fractional
    `start_beat` / `end_beat` coordinates to every note.
    """
    all_starts = [n["start"] for tr in tracks_out for n in tr["notes"]]
    first_note = min(all_starts) if all_starts else 0.0
    spb = 60.0 / max(30.0, bpm)

    # Deduplicate and keep strictly increasing finite beat timestamps
    clean_bt = sorted({round(float(x), 4) for x in beat_times if np.isfinite(x) and x >= 0.0})
    bt = np.array(clean_bt, dtype=float)
    # Drop leading beats that occur in silence well before the first musical note
    while bt.size > 1 and bt[1] <= first_note + 0.08:
        bt = bt[1:]

    if bt.size >= 4:
        ibi0 = float(np.median(np.diff(bt[: min(6, bt.size)])))
        ibi0 = max(0.25, min(1.5, ibi0))
        while bt[0] - first_note > ibi0 * 0.20:
            bt = np.insert(bt, 0, bt[0] - ibi0)

        if first_note < bt[0]:
            bt[0] = first_note

        ibi_end = float(np.median(np.diff(bt[-min(6, bt.size):])))
        ibi_end = max(0.25, min(1.5, ibi_end))
        last_t = max(dur_sec, max((n["end"] for tr in tracks_out for n in tr["notes"]), default=dur_sec))
        extra = []
        t_cur = float(bt[-1])
        while t_cur < last_t + ibi_end * 2.0:
            t_cur += ibi_end
            extra.append(t_cur)
        if extra:
            bt = np.concatenate([bt, np.array(extra, dtype=float)])

        beat_idx = np.arange(bt.size, dtype=float)
        for tr in tracks_out:
            for n in tr["notes"]:
                sb = float(np.interp(n["start"], bt, beat_idx))
                eb = float(np.interp(n["end"], bt, beat_idx))
                if eb <= sb + 0.05:
                    eb = sb + max(0.125, (n["end"] - n["start"]) / spb)
                n["start_beat"] = round(max(0.0, sb), 4)
                n["end_beat"] = round(max(n["start_beat"] + 0.0625, eb), 4)
        return [round(float(x), 4) for x in bt.tolist()]
    else:
        origin = first_note if first_note > 0.08 else 0.0
        for tr in tracks_out:
            for n in tr["notes"]:
                sb = max(0.0, (n["start"] - origin) / spb)
                eb = max(sb + 0.0625, (n["end"] - origin) / spb)
                n["start_beat"] = round(sb, 4)
                n["end_beat"] = round(eb, 4)
        return []


def main() -> None:
    ap = argparse.ArgumentParser(description="Local AI audio-to-tab transcriber for Cuerdas")
    ap.add_argument("--input", required=True, help="Path to audio/video file")
    ap.add_argument("--stems", default="guitar", help="Comma-separated stems: guitar,bass,piano,drums,vocals,other")
    ap.add_argument("--skip-separation", action="store_true", help="Skip Demucs stem separation (fast solo mode)")
    ap.add_argument("--start", type=float, default=0.0, help="Start offset in seconds")
    ap.add_argument("--duration", type=float, default=0.0, help="Max duration in seconds (0 = full track)")
    ap.add_argument("--bpm", type=float, default=0.0, help="Manual BPM (0 = auto-detect)")
    ap.add_argument("--sensitivity", type=float, default=0.55, help="Detection sensitivity 0.0..1.0")
    ap.add_argument("--output", required=True, help="Output JSON path")
    args = ap.parse_args()

    wanted = [s.strip().lower() for s in args.stems.split(",") if s.strip()]
    if not wanted:
        wanted = ["guitar"]

    with tempfile.TemporaryDirectory(prefix="cuerdas_tx_") as tmp:
        wav_path = os.path.join(tmp, "input.wav")
        emit(0.05, "Decodificando audio con ffmpeg...")
        dur_sec = decode_audio(args.input, wav_path, args.start, args.duration)

        if args.bpm > 20.0:
            bpm, beat_times = analyze_beats(wav_path, args.bpm)
            emit(0.10, f"Usando tempo manual: {bpm:.0f} BPM")
        else:
            emit(0.10, "Analizando pulso y tempo automáticamente...")
            bpm, beat_times = analyze_beats(wav_path, 0.0)
            emit(0.12, f"Tempo detectado: {bpm:.0f} BPM ({len(beat_times)} pulsos)")

        if args.skip_separation:
            stem_files = {wanted[0]: wav_path}
            stems_to_run = [wanted[0]]
            emit(0.40, "Modo instrumento solista (máxima fidelidad, sin Demucs)...")
        else:
            stem_files = separate_stems(wav_path, tmp)
            stems_to_run = [s for s in wanted if s in stem_files]

        tracks_out = []
        n = max(1, len(stems_to_run))
        for i, stem in enumerate(stems_to_run):
            prog = 0.55 + (i / n) * 0.38
            emit(prog, f"Transcribiendo {stem} ({i + 1}/{n})...")
            src = stem_files[stem]
            if stem == "drums":
                notes = transcribe_drums(src, args.sensitivity)
            else:
                notes = transcribe_melodic(src, stem, args.sensitivity)
            tracks_out.append({
                "stem": stem,
                "notes": notes,
            })

        emit(0.95, "Alineando notas al pulso musical...")
        aligned_beats = attach_beat_positions(tracks_out, bpm, beat_times, dur_sec)

        result = {
            "bpm": bpm,
            "duration_sec": round(dur_sec, 3),
            "beat_times": aligned_beats,
            "tracks": tracks_out,
        }
        with open(args.output, "w", encoding="utf-8") as f:
            json.dump(result, f, allow_nan=False)
        emit(1.0, "Transcripción completada.")


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        sys.stderr.write(f"ERROR {exc}\n")
        sys.stderr.flush()
        sys.exit(1)
