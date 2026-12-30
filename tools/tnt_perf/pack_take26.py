"""Mux a --showcase capture using the game's output cursor and the live RGB timestamps."""
import argparse
import json
from pathlib import Path
from fractions import Fraction
import hashlib
import struct
import av
import numpy as np


def pack(folder, dest):
    clip = json.loads((folder/"clip.json").read_text(encoding="utf-8"))
    report = json.loads((folder/"report.json").read_text(encoding="utf-8"))
    if not report.get("showcase") or not report.get("completed") or report.get("exit") != 0:
        raise ValueError("only complete showcase captures")
    options = dict(line.split(":",1) for line in report["options"].splitlines() if ":" in line)
    if not all(float(options["soundCategory_"+k])==0 for k in ("music","record")):
        raise ValueError("game sound effects only")
    width,height = clip["size"]
    times = clip["timestamps_us"]
    slots = [v*60//1_000_000 for v in times]
    if not times or len(times)!=clip["frames"] or any(a>=b for a,b in zip(slots,slots[1:])):
        raise ValueError("source frame order")
    if min(width,height)<2 or (width|height)&1 or width*height>1920*1080:
        raise ValueError("invalid frame size")
    if dest.exists() or dest.with_suffix(".timing.json").exists() or dest.suffix!=".mp4":
        raise ValueError("use a new .mp4 path")
    video_pts = [s-slots[0] for s in slots]
    audio = clip["audio"]
    if audio["failed"] or audio["frames_pushed"] != audio["frames_written"]:
        raise ValueError("short WAV")
    rate = audio["sample_rate"]
    if audio["channels"]!=2 or rate not in (44100,48000,96000):
        raise ValueError("expected stereo game mixer")
    start = clip["audio_frame"]+round(times[0]*rate/1_000_000)
    cursor_us = round(1_000_000*(clip["audio_end_frame"]-clip["audio_frame"])/rate)
    mismatch_us = cursor_us-clip["elapsed_us"]
    if abs(mismatch_us)>50_000:
        raise ValueError(f"audio drift {mismatch_us}us")
    audio_len = round((video_pts[-1]+1)*rate/60)
    with av.open(str(folder/"game.wav")) as wav:
        stream = wav.streams.audio[0]
        if stream.rate!=rate or stream.codec_context.channels!=2:
            raise ValueError("mismatched audio format")
        frames = []
        count=0
        for sample in wav.decode(stream):
            if sample.format.name!="flt": raise ValueError(sample.format.name)
            count+=sample.samples
            if count<=start: continue
            offset = max(0,start-count+sample.samples)
            end = min(sample.samples,start+audio_len-count+sample.samples)
            frames.append(sample.to_ndarray().reshape(-1,2)[offset:end])
            if count>=start+audio_len:break
    pcm = np.ascontiguousarray(np.concatenate(frames).T)
    if pcm.shape != (2,audio_len) or not np.isfinite(pcm).all() or float(np.max(np.abs(pcm))) < .001:
        raise ValueError(("invalid sound",pcm.shape,audio_len))
    step = Fraction(1,60)
    audio_step = Fraction(1,rate)
    bpp = 3*width*height
    with (folder/"live.rgb").open("rb") as raw, av.open(str(dest),"w",options={"movflags":"+faststart"}) as output:
        video = output.add_stream("libx264",rate=60)
        video.width,video.height,video.pix_fmt=width,height,"yuv420p"
        video.codec_context.time_base = video.time_base=step
        video.codec_context.thread_count=2
        video.options={"preset":"veryfast","crf":"14","bf":"0","threads":"2"}
        sound = output.add_stream("aac", rate=rate)
        sound.layout="stereo"
        sound.bit_rate=224000
        sound.codec_context.time_base = sound.time_base=audio_step
        sound.codec_context.thread_count=1
        offset=0
        for i,(t,p) in enumerate(zip(times,video_pts)):
            if struct.unpack("<I",raw.read(4))[0] != t:
                raise ValueError("image time changed")
            rgb=np.frombuffer(raw.read(bpp),dtype=np.uint8).reshape(height,width,3)
            frame=av.VideoFrame.from_ndarray(rgb,format="rgb24")
            frame.pts,frame.time_base=p,step
            for packet in video.encode(frame):output.mux(packet)
            goal = round((p+1)*rate/60)
            while offset<goal:
                part=np.ascontiguousarray(pcm[:,offset:offset+1024])
                samples=av.AudioFrame.from_ndarray(part,format="fltp",layout="stereo")
                samples.sample_rate,samples.pts,samples.time_base=rate,offset,audio_step
                for packet in sound.encode(samples):output.mux(packet)
                offset+=part.shape[1]
        if raw.read(1) or offset != audio_len:raise ValueError("unreported frames")
        for encoder in (video,sound):
            for packet in encoder.encode():output.mux(packet)
    with av.open(str(dest)) as result:
        result.streams.video[0].thread_count=2
        decoded = [v.pts*v.time_base for v in result.decode(video=0)]
        if decoded != [p*step for p in video_pts]:
            raise ValueError("image count or gaps changed")
    with av.open(str(dest)) as result:
        track = result.streams.audio[0]
        if track.rate!=rate or track.channels!=2:raise ValueError("wrong output audio format")
        decoded_pcm=np.concatenate([f.to_ndarray() for f in result.decode(audio=0)],axis=1)
    if abs(decoded_pcm.shape[1]-audio_len)>1024:raise ValueError("audio duration changed")
    depth=min(decoded_pcm.shape[1],audio_len)
    x,y=pcm[:,:depth],decoded_pcm[:,:depth]
    corr=float(np.sum(x*y,dtype=float)/(np.sum(x*x,dtype=float)*np.sum(y*y,dtype=float))**0.5)
    if not corr>=.9:raise ValueError(("decoded audio check",corr))
    summary=dict(sha256=hashlib.sha256(dest.read_bytes()).hexdigest(), size=[width,height],
                 source_frames=len(times),decoded=len(decoded),source_slots=slots[-1]+1,
                 empty_slots=slots[-1]+1-len(times),max_source_gap_ms=max(np.diff(times)).item()/1000,
                 slots_covered_pct=round(100*len(times)/(slots[-1]+1),3),
                 source_times_preserved=True,no_synthesized_frames=True,span_s=float(decoded[-1]+step),
                 game_audio="stereo AAC, no music",samples=audio_len,sample_rate=rate,
                 audio_clock_offset_ms=mismatch_us/1000,decoded_correlation=round(corr,5))
    dest.with_suffix(".timing.json").write_text(json.dumps(summary,indent=2)+"\n",encoding="utf-8")
    print(summary)


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder",type=Path)
    p.add_argument("dest",type=Path)
    v=p.parse_args()
    pack(v.folder,v.dest)
