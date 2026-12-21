"""Local HTTP playback smoke test using the shipped FFmpeg pair, no account."""
from dataclasses import replace
import http.server
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from unittest.mock import patch
from test_highest import q, info, note, FLV, HLS


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, timeout=60,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)).stdout


def test_playback(tools, root):
    ff, probe = tools/"ffmpeg.exe", tools/"ffprobe.exe"
    master = ["#EXTM3U", "#EXT-X-VERSION:3"]
    for i, width in enumerate((720, 1080, 2160)):
        height = width * 16 // 9
        run(ff, "-nostdin", "-v", "error", "-f", "lavfi", "-i",
            f"color=c=navy:s={width}x{height}:r=15:d=2", "-f", "lavfi", "-i",
            f"sine=frequency={440+i*110}:sample_rate=48000:duration=2", "-c:v", "libx264",
            "-preset", "ultrafast", "-threads", "4", "-g", "15", "-c:a", "aac",
            "-hls_time", "1", "-hls_list_size", "0", "-f", "hls", root / f"{width}.m3u8")
        master.extend([f"#EXT-X-STREAM-INF:BANDWIDTH={width*4000},RESOLUTION={width}x{height}",
                       f"{width}.m3u8"])
    (root/"master.m3u8").write_text("\n".join(master)+"\n", encoding="ascii")
    run(ff, "-nostdin", "-v", "error", "-i", root/"720.m3u8", "-c", "copy", root/"low.flv")

    class Out(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **kw):
            super().__init__(*a, directory=str(root), **kw)
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/slow.m3u8":
                time.sleep(1.7)
                self.path = "/1080.m3u8"
            elif self.path == "/dropped.m3u8":
                self.close_connection = True
                return
            return super().do_GET()

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Out) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}/"
        start = q._start
        local = {FLV: base+"low.flv", HLS: base+"master.m3u8"}
        def probe_fixture(exe, candidate):
            return start(exe, replace(candidate, url=local[candidate.url]))
        try:
            with patch.object(q, "_start", side_effect=probe_fixture):
                for label, expected in [(None, 720), ("1080.m3u8", 1080), ("master.m3u8", 2160),
                                        ("slow.m3u8", 1080), ("dropped.m3u8", 720)]:
                    urls = [] if not label else [q.Candidate(HLS, "hls", "OD")]
                    if label:
                        local[HLS] = base + label
                    stream = q.choose(info(), urls, probe)
                    result = note(stream)
                    print("playback", label, result, stream.aix_video_index, stream.aix_audio_index)
                    assert result["width"] == expected and result["partial"] == (label == "dropped.m3u8")
                    vi, ai = stream.aix_video_index, stream.aix_audio_index
                    if expected == 2160:
                        assert vi == 4 and ai == 5
                    output = root / f"captured-{label}-{expected}.mp4"
                    run(ff, "-v", "error", "-nostdin", "-i", local[stream.url],
                        "-map", f"0:{vi}" if vi is not None else "0:v:0",
                        "-map", f"0:{ai}" if ai is not None else "0:a:0",
                        "-c", "copy", output)
                    streams = json.loads(run(probe,"-v","error","-show_entries",
                        "stream=width,height,codec_type","-of","json",output))["streams"]
                    assert streams[0]["width"] == expected and streams[1]["codec_type"] == "audio"
                    run(ff, "-v", "error", "-xerror", "-nostdin", "-i", output, "-f", "null", "-")
        finally:
            server.shutdown()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as path:
        test_playback(Path(sys.argv[1]), Path(path))
