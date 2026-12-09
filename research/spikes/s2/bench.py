#!/usr/bin/env python3
"""Run bounded FFmpeg benchmarks; retain each process's stderr and wall time."""
import argparse
import concurrent.futures
import json
import pathlib
import re
import shlex
import statistics
import subprocess
import time

p = argparse.ArgumentParser()
p.add_argument('--ffmpeg', required=True)
p.add_argument('--input', required=True)
p.add_argument('--out', required=True)
p.add_argument('--label', required=True)
p.add_argument('--mode', choices=['video', 'audio'], required=True)
p.add_argument('--encoder', default='h264_videotoolbox')
p.add_argument('--parallel', type=int, default=1)
p.add_argument('--runs', type=int, default=3)
a = p.parse_args()
out = pathlib.Path(a.out)
out.mkdir(parents=True, exist_ok=True)
cmd = [a.ffmpeg, '-hide_banner', '-nostdin', '-benchmark', '-i', a.input, '-t', '60', '-map', '0:v:0', '-map', '0:a:0']
if a.mode == 'video':
    cmd += ['-vf', 'scale=1920:1080', '-c:v', a.encoder, '-b:v', '8M']
else:
    cmd += ['-c:v', 'copy']
cmd += ['-c:a', 'aac', '-ac', '2', '-b:a', '192k', '-f', 'null', '-']
records = []
for run in range(a.runs):
    procs = []
    for job in range(a.parallel):
        log = out / f'{a.label}-r{run+1}-j{job+1}.log'
        f = log.open('wb')
        start = time.monotonic()
        proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=f)
        procs.append((proc, f, start, log))
    def wait(item):
        proc, f, start, log = item
        code = proc.wait(timeout=600)
        end = time.monotonic()
        f.close()
        return code, end - start, log
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.parallel) as pool:
        finished = list(pool.map(wait, procs))
    for code, wall, log in finished:
        text = log.read_text(errors='replace')
        speeds = re.findall(r'speed=\s*([0-9.]+)x', text)
        record = {'exit': code, 'wall_s': wall, 'wall_factor': 60/wall, 'ffmpeg_speed': float(speeds[-1]) if speeds else None, 'log': str(log)}
        records.append(record)
        if code or not speeds:
            raise SystemExit(f'failed: {record}')
result = {'command': cmd, 'command_shell': shlex.join(cmd), 'label': a.label, 'parallel': a.parallel, 'runs': a.runs, 'records': records, 'median_wall_factor': statistics.median(r['wall_factor'] for r in records), 'min_wall_factor': min(r['wall_factor'] for r in records), 'median_ffmpeg_speed': statistics.median(r['ffmpeg_speed'] for r in records)}
(out / (a.label + '.json')).write_text(json.dumps(result, indent=2) + '\n')
print(json.dumps(result, indent=2))
