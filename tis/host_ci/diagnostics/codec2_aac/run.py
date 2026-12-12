#!/usr/bin/env python3
"""固定版FDKと、適用前後の実C2処理を同じ入力で検証する。"""

import array
import concurrent.futures
import csv
import math
import os
from pathlib import Path
import re
import subprocess
import sys


def run(command, **kwargs):
    subprocess.run(command, check=True, **kwargs)


def prepare(source, destination):
    destination.mkdir(parents=True, exist_ok=True)
    for name in ["C2SoftAacDec.h", "AacOutputChannelOrder.h", "DrcPresModeWrap.h", "DrcPresModeWrap.cpp"]:
        path = source / name
        if path.exists():
            (destination / name).write_bytes(path.read_bytes())
    text = (source / "C2SoftAacDec.cpp").read_text()
    # Androidのinclude、パラメーター格納、factoryだけをホスト境界に置換する。
    # process、リング操作、drain、flush、およびFDK呼出しは原文をコンパイルする。
    text = re.sub(r"^#include .*$", "", text, flags=re.M)
    first = text.index("class C2SoftAacDec::IntfImpl :")
    last = text.index("C2SoftAacDec::C2SoftAacDec(", first)
    text = text[:first] + '#include "intf.h"\n\n' + text[last:]
    text = text[:text.index("class C2SoftAacDecFactory")] + "\n}\n"
    (destination / "decoder.cpp").write_text(
        '#include "C2SoftAacDec.h"\n#include "tpdec_lib.h"\n' + text
    )


def read_pcm(directory, name):
    samples = array.array("h")
    samples.frombytes((directory / f"{name}.pcm").read_bytes())
    return list(samples)


def rows(directory, name):
    with (directory / f"{name}.csv").open() as stream:
        return [[int(value) for value in row] for row in csv.reader(stream)]


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def tone_power(channel, frequency, rate=48000):
    # 既存fixtureの音源周波数を直接照合する。先頭4 AUを除き、各AUにHann窓を掛ける。
    size = 1024
    weights = []
    for index in range(size):
        window = 0.5 - 0.5 * math.cos(2 * math.pi * index / (size - 1))
        phase = 2 * math.pi * frequency * index / rate
        weights.append(window * complex(math.cos(phase), math.sin(phase)))
    power = 0.0
    for start in range(4 * size, len(channel), size):
        amplitude = sum(sample * weight for sample, weight in zip(channel[start:start + size], weights))
        power += abs(amplitude) ** 2
    return power


def check_transition_pcm(baseline, patched, case, prefix, tones, rate=48000):
    reference = read_pcm(baseline, case)
    stable = read_pcm(patched, prefix)
    pcm = read_pcm(patched, case)
    # 単独でEOSまで処理した旧設定のPCMと一致する範囲を保護する。
    # 無修正版の切替境界にある波形差まで必須にしない。
    end = next((i for i, (old, expected) in enumerate(zip(reference, stable)) if old != expected), len(stable))
    check(end >= rows(patched, prefix)[0][6] and pcm[:end] == stable[:end],
          case + ": PCM regressed in the previously correct prefix")
    stride = len(tones)
    tail = pcm[len(stable):]
    following = rows(patched, case)[9:]
    start = 0
    for row in following:
        stop = start + row[6]
        check(any(tail[start:stop]), case + ": silent PCM after the transition")
        start = stop
    check(start == len(tail), case + ": PCM length disagrees with completed works")
    for index, frequency in enumerate(tones):
        channel = tail[index::stride]
        wanted = tone_power(channel, frequency, rate)
        adjacent = tone_power(channel, frequency + 110, rate)
        check(wanted > 10 * adjacent,
              f"{case}: source tone missing from channel {index} after the transition")


def validate(baseline, patched):
    fixtures = ["lc1", "lc2", "pce3", "pce4", "fixed3", "fixed4", "he", "ps", "implicit_ps", "front", "rear1", "rear2"]
    formats = {
        "lc1": (24000, 1, 0x4, 1024), "lc2": (24000, 2, 0xC, 2048),
        "pce3": (48000, 3, 0x40C, 3072), "pce4": (48000, 4, 0xCC, 4096),
        "fixed3": (48000, 3, 0x1C, 3072), "fixed4": (48000, 4, 0x41C, 4096),
        "he": (48000, 2, 0xC, 4096), "ps": (48000, 2, 0xC, 4096),
        "implicit_ps": (48000, 2, 0xC, 4096), "front": (48000, 2, 0xC, 2048),
        "rear1": (48000, 1, 0x4, 1024), "rear2": (48000, 2, 0xC, 2048),
    }
    for name in fixtures:
        expected = read_pcm(baseline, name + "_normal")
        check(any(expected), name + ": reference PCM is silent")
        check(read_pcm(patched, name + "_normal") == expected, name + ": normal PCM regression")
        check(read_pcm(patched, name + "_same") == expected, name + ": repeated CSD changed PCM")
        for suffix in ["_normal", "_same"]:
            metadata = rows(patched, name + suffix)
            check(len(metadata) == 22 and all(tuple(row[3:7]) == formats[name] for row in metadata),
                  name + suffix + ": output format notification/PCM length")
    dual = read_pcm(patched, "dual_sce")
    check(dual == read_pcm(baseline, "dual_sce"), "dual SCE: PCM regression")
    metadata = rows(patched, "dual_sce")
    check(len(dual) == 22 * 2048 and len(metadata) == 22 and all(
        tuple(row[3:7]) == (48000, 2, 0xC, 2048) for row in metadata
    ), "dual SCE: output format notification/PCM length")
    left, right = dual[::2], dual[1::2]
    check(any(left) and any(right), "dual SCE: a channel is silent")
    for frequency, intended, other in [(440, left, right), (1100, right, left)]:
        wanted, leaked = tone_power(intended, frequency), tone_power(other, frequency)
        check(wanted > 0 and wanted > 10000 * leaked, f"dual SCE: {frequency} Hz separation below 40 dB")
        separation = 10 * math.log10(wanted / leaked) if leaked else math.inf
        print(f"dual SCE: {frequency} Hz separation {separation:.1f} dB")
    for name in ["pce3", "pce4", "fixed3", "fixed4", "he", "ps"]:
        check(read_pcm(patched, name + "_adts") == read_pcm(patched, name + "_normal"), name + ": ADTS differs")
        check(rows(patched, name + "_adts") == rows(patched, name + "_normal"), name + ": ADTS output format/PTS")
    for channels in (3, 4):
        # encode()のWAV順入力を、FL/FR/FC（4chではBCも）の実PCMと照合する。
        name = f"fixed{channels}_normal"
        pcm = read_pcm(patched, name)
        for index in range(channels):
            samples = pcm[index::channels]
            powers = [tone_power(samples, 300 + 220 * tone) for tone in range(channels)]
            wanted = powers.pop(index)
            check(wanted > 100 * max(powers), f"{name}: tone in wrong channel {index}")
        normal_rows = rows(patched, name)
        failed = f"fixed{channels}_map_failure"
        failed_rows = rows(patched, failed)
        omitted = [index for index, row in enumerate(failed_rows) if row[6] == 0]
        check(len(failed_rows) == len(normal_rows) and len(omitted) == 1,
              failed + ": mapping failure did not omit exactly one work's PCM")
        index = omitted[0]
        start = sum(row[6] for row in normal_rows[:index])
        end = start + normal_rows[index][6]
        check(read_pcm(patched, failed) == pcm[:start] + pcm[end:],
              failed + ": mapping failure changed another work's PCM")
        expected_metadata = normal_rows[index][:6] + [0, normal_rows[index][7]]
        check(failed_rows == normal_rows[:index] + [expected_metadata] + normal_rows[index + 1:],
              failed + ": mapping failure changed work metadata")
    front = read_pcm(baseline, "front_normal")
    for channels, mask in [(3, 0x40C), (4, 0xCC)]:
        name = f"pce{channels}_normal"
        rear = read_pcm(baseline, f"rear{channels - 2}_normal")
        expected = []
        for frame in range(len(front) // 2):
            expected.extend(front[frame * 2:frame * 2 + 2])
            expected.extend(rear[frame * (channels - 2):(frame + 1) * (channels - 2)])
        check(read_pcm(patched, name) == expected, name + ": front/rear PCM differs from separate sources")
        check(all(row[5] == mask and row[6] == 1024 * channels for row in rows(patched, name)), name + ": mask/length")
    pcm = read_pcm(patched, "pce4_normal")
    expected = pcm[:9 * 4096]
    for index in range(9 * 4096, len(pcm), 4):
        expected.extend(pcm[index + 2:index + 4] + pcm[index:index + 2])
    check(read_pcm(patched, "layout4") == expected, "pending work received the next PCE's channel order")
    layout_rows = rows(patched, "layout4")
    check(all(row[5] == (0xCC if i < 9 else 0x30C) for i, row in enumerate(layout_rows)), "PCE mask update")
    for name in ("mono_he", "ps"):
        for suffix in ("_from_he", "_to_he"):
            case = name + suffix
            reference = rows(baseline, case)
            check(rows(patched, case) == reference, case + ": same-size HE-AAC work metadata changed")
            check(len(reference) == 22 and all(tuple(row[3:7]) == formats["he"] for row in reference),
                  case + ": CSD change did not keep 48 kHz two-channel output")
            source = "he" if suffix == "_from_he" else name
            tones = (300, 300) if name == "mono_he" and suffix == "_from_he" else (300, 520)
            check_transition_pcm(baseline, patched, case, source + "_prefix8", tones)
    for direction, rates in [("up", (44100, 48000)), ("down", (48000, 44100))]:
        case = "fixed4_rate_" + direction
        observed = rows(patched, case)
        check(len(observed) == 22 and all(
            tuple(row[3:7]) == (rates[i >= 9], 4, 0x41C, 4096) for i, row in enumerate(observed)
        ), case + ": output rate/mask/PCM length")
        source = "fixed4_44100" if direction == "up" else "fixed4"
        check_transition_pcm(baseline, patched, case, source + "_prefix8", (300, 520, 740, 960), rates[1])
    for name in ["pce3", "pce4", "ps"]:
        for old, new in [(8, 2), (2, 8), (8, 1), (1, 8)]:
            case = f"{name}_limit{old}-{new}"
            result = read_pcm(patched, case)
            native_channels = {"pce3": 3, "pce4": 4, "ps": 2}[name]
            channels = min(native_channels, new)
            mask = {1: 0x4, 2: 0xC, 3: 0x40C, 4: 0xCC}[channels]
            samples = (2048 if name == "ps" else 1024) * channels
            following = rows(patched, case)[9:]
            check(len(following) == 13 and all(
                row[3] == 48000 and row[4] == channels and row[5] == mask and row[6] == samples
                for row in following
            ), name + ": new output width/mask/PCM length differs from limit")
            if name == "ps" and old != 1 and new != 1:
                check(result == read_pcm(patched, "ps_normal"), "unchanged PS output width interrupted PCM")
            else:
                if name == "ps" and old == 1:
                    check_transition_pcm(baseline, patched, case, "ps_prefix1", (300, 520))
                elif name != "ps":
                    prefix = read_pcm(patched, f"{name}_prefix{old}")
                    check(result[:len(prefix)] == prefix, name + ": old output changed at channel-limit boundary")
                expected_rows = rows(patched, f"{name}_prefix{old}")
                observed = rows(patched, case)[:9]
                check(observed == expected_rows, name + ": old work size/PTS/format changed")
    for name in ["pce4_empty_eos", "pce4_drain"]:
        check(read_pcm(patched, name) == pcm, name + ": incomplete PCM")
    check(read_pcm(patched, "ps_flush") == read_pcm(baseline, "ps_flush"), "flush continuation regressed")
    check(all(tuple(row[3:7]) == formats["ps"] for row in rows(patched, "ps_flush")),
          "resume lost the queried PS output format")
    fault = read_pcm(patched, "ps_flush_fault")
    check(any(fault) and fault in (read_pcm(baseline, "ps_flush_fault"), read_pcm(patched, "ps_flush")),
          "a single flush decode error stopped or changed resumed PCM")
    recovery = rows(patched, "ps_flush_fault")
    check(len(recovery) == 13 and recovery == rows(baseline, "ps_flush_fault"),
          "recovered PS work size/PTS/format differs from LineageOS")
    for codec in ("lc", "ps"):
        reference = f"{codec}_pool_0"
        expected = read_pcm(baseline, reference)
        for failures in (0, 1, 2):
            name = f"{codec}_pool_{failures}"
            check(read_pcm(baseline, name) == read_pcm(patched, name) == expected and any(expected),
                  name + ": flush after allocation failure changed PCM")
            check(rows(baseline, name) == rows(patched, name) == rows(baseline, reference),
                  name + ": flush after allocation failure changed work metadata")
            check((baseline / (name + ".flush")).read_text() == (patched / (name + ".flush")).read_text(),
                  name + ": flush after allocation failure changed FDK drain count")
    layout_after_flush = rows(patched, "layout4_flush")
    check(len(layout_after_flush) == 12 and
          all(tuple(row[3:7]) == (48000, 4, 0x30C, 4096) for row in layout_after_flush),
          "resume lost the four-channel layout whose notifying work was flushed")
    for path in patched.glob("*.csv"):
        for row in rows(patched, path.stem):
            check(row[7] == 1 and row[1] == row[2], path.stem + ": uncompleted work or wrong PTS")
    print(f"AAC host checks: {len(list(baseline.glob('*.csv')))} baseline comparisons and "
          f"{len(list(patched.glob('*.csv')))} patched scenarios passed; "
          "independent dual SCE, PCE and fixed 3/4ch PCM/masks, pending PCE order, LC/HE/HEv2, repeated CSD, "
          "channel limits, EOS/drain/flush")


def main():
    platform, fdk, build = map(Path, sys.argv[1:])
    adapter = Path(__file__).resolve().parent
    compiler = os.environ.get("CXX", "c++")
    includes = [arg for path in sorted(fdk.glob("lib*/include")) for arg in ["-I", str(path)]]
    objects = build / "fdk-objects"
    objects.mkdir(parents=True, exist_ok=True)

    def compile_fdk(source):
        target = objects / (source.parent.parent.name + "_" + source.stem + ".o")
        run([compiler, "-std=c++17", "-O2", "-DSUPPRESS_BUILD_DATE_INFO", *includes, "-c", str(source), "-o", str(target)])
        return str(target)

    # 固定版Android.bpのlibFraunhoferAACと同じモジュールの翻訳単位を使う。
    with concurrent.futures.ThreadPoolExecutor(max_workers=min(4, os.cpu_count() or 1)) as workers:
        compiled = list(workers.map(compile_fdk, sorted(fdk.glob("lib*/src/*.cpp"))))
    library = objects / "libfdk.a"
    run(["ar", "rcs", str(library), *compiled])
    source = platform / "media/codec2/components/aac"
    original = build / "original-aac"
    original.mkdir(exist_ok=True)
    for name in ["C2SoftAacDec.cpp", "C2SoftAacDec.h", "DrcPresModeWrap.cpp", "DrcPresModeWrap.h"]:
        (original / name).write_bytes(subprocess.check_output(
            ["git", "show", "HEAD:media/codec2/components/aac/" + name], cwd=platform
        ))
    results = []
    for name, path in [("baseline", original), ("patched", source)]:
        destination = build / name
        prepare(path, destination)
        log = destination / "utils/Log.h"
        log.parent.mkdir(exist_ok=True)
        log.write_text("#pragma once\n#define ALOGV(...) ((void)0)\n")
        executable = destination / "test"
        run([compiler, "-std=c++17", "-O2", "-I", str(adapter), "-I", str(destination), *includes,
             str(adapter / "test.cpp"), str(destination / "DrcPresModeWrap.cpp"), str(library), "-o", str(executable)])
        result = destination / "results"
        command = [str(executable), str(result)]
        if name == "baseline":
            command.append("--baseline")
        run(command)
        results.append(result)
    validate(*results)


if __name__ == "__main__":
    main()
