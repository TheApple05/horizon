"""Encode timestamped frames from tnt_load --clip. Retain gaps as holds.
    python pack_clip.py <folder> <file.mp4>
Requires PyAV, numpy and an FFmpeg build with libx264. Raw files are untouched.
"""
import argparse
from fractions import Fraction
import json
from pathlib import Path
import struct


def pack(folder, dest):
    import av
    import numpy
    clip = json.loads((folder / "clip.json").read_text(encoding="utf-8"))
    width, height = clip["size"]
    n = width * height * 3
    if dest.exists() or dest.suffix != ".mp4":
        raise RuntimeError("choose a fresh .mp4 path")
    if min(width, height) < 2 or (width | height) & 1 or n > 1920 * 1080 * 3:
        raise RuntimeError("need an even-sized recording up to 1080p")
    times = clip["timestamps_us"]
    slots = [t * 60 // 1_000_000 for t in times]
    if not slots or len(slots) != clip["frames"] or any(a >= b for a,b in zip(slots,slots[1:])):
        raise RuntimeError("bad input timestamps")
    pts = [s-slots[0] for s in slots]
    step = Fraction(1,60)
    with (folder / "live.rgb").open("rb") as source, av.open(str(dest),"w") as out:
        stream = out.add_stream("libx264",rate=60)
        stream.width,stream.height = width,height
        stream.pix_fmt = "yuv420p"
        stream.codec_context.time_base = stream.time_base = step
        stream.codec_context.thread_count = 2
        stream.options = {"preset":"veryfast","crf":"14","bf":"0","threads":"2"}
        for t,p in zip(times,pts):
            if struct.unpack("<I",source.read(4))[0] != t:
                raise RuntimeError("wrong source timestamp")
            data = source.read(n)
            pixels = numpy.frombuffer(data,dtype=numpy.uint8).reshape((height,width,3))
            frame = av.VideoFrame.from_ndarray(pixels,format="rgb24")
            frame.pts = p
            frame.time_base = step
            for packet in stream.encode(frame):
                out.mux(packet)
        if source.read(1):
            raise RuntimeError("unreported frames")
        for packet in stream.encode():
            out.mux(packet)
    with av.open(str(dest)) as result:
        stream = result.streams.video[0]
        stream.thread_count = 2
        if len(result.streams) != 1 or (stream.width,stream.height) != (width,height):
            raise RuntimeError("unexpected dimensions or streams")
        decoded = [frame.pts*frame.time_base for frame in result.decode(video=0)]
        if decoded != [p*step for p in pts]:
            raise RuntimeError("frame count or gaps changed")
    proof = {"file":dest.name,"decoded":len(decoded),"slots":pts[-1]+1,"size":[width,height],
             "span_s":float(decoded[-1]),"empty_slots":pts[-1]+1-len(decoded),
             "source_start_us":times[0],"source_end_us":times[-1],"no_generated_images":True}
    dest.with_suffix(".timing.json").write_text(json.dumps(proof,indent=2)+"\n",encoding="utf-8")
    print(proof)


if __name__ == "__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder",type=Path)
    p.add_argument("dest",type=Path)
    a=p.parse_args()
    pack(a.folder,a.dest)
