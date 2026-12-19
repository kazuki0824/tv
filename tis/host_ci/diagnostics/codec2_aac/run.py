#!/usr/bin/env python3
"""固定版FDKと、適用前後の実C2処理を同じ入力で検証する。"""

import array
import concurrent.futures
import csv
from functools import lru_cache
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
    for name in ["C2SoftAacDec.h", "AacOutputChannelOrder.h", "DrcPresModeWrap.h", "DrcPresModeWrap.cpp",
                 "AacOutputTransition.h", "AacOutputTransition.cpp"]:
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


@lru_cache
def tone_weights(size, frequency, rate):
    weights = []
    for index in range(size):
        window = 0.5 - 0.5 * math.cos(2 * math.pi * index / (size - 1))
        phase = 2 * math.pi * frequency * index / rate
        weights.append(window * complex(math.cos(phase), math.sin(phase)))
    return tuple(weights)


def tone_power(channel, frequency, rate=48000, skip=4096):
    # AAC-LDの512サンプルも、区間全体にHann窓を掛けて音源周波数を照合する。
    size = min(1024, len(channel) - skip)
    if size < 2:
        return 0.0
    weights = tone_weights(size, frequency, rate)
    power = 0.0
    for start in range(skip, len(channel), size):
        amplitude = sum(sample * weight for sample, weight in zip(channel[start:start + size], weights))
        power += abs(amplitude) ** 2
    return power


def pcm_energy(pcm):
    return sum(sample * sample for sample in pcm)


def is_quiet(pcm):
    # 44.1 kHzの試験音に入れた無音区間を、符号化の残響を許して識別する。
    return pcm_energy(pcm) <= len(pcm) * 128 ** 2


def check_pcm_work_energy(pcm, reference, metadata, case, *, steady=None):
    check(len(pcm) == len(reference), case + ": PCM length differs from reference")
    start = 0
    for index, row in enumerate(metadata):
        stop = start + row[6]
        expected = pcm_energy(reference[start:stop])
        if steady is not None and len(steady[index]) == row[6] and is_quiet(steady[index]):
            # 独立復号で静かな区間には、切替版だけに残る残響を要求しない。
            expected = 0
        observed = pcm_energy(pcm[start:stop])
        # 境界波形に依存せず、固定試験音より20 dB以上小さいworkを検出する。
        check(100 * observed >= expected, f"{case}: work {index} lost its audio")
        start = stop
    check(start == len(pcm), case + ": PCM length disagrees with completed works")


def check_transition_prefix_metadata(observed, standalone, baseline, case):
    check(all(
        row[:6] == expected[:6] and row[7:] == expected[7:]
        and row[6] in (expected[6], legacy[6])
        for row, expected, legacy in zip(observed[:9], standalone[:9], baseline[:9], strict=True)
    ), case + ": old work size/PTS/format regressed")


def matching_pcm_prefix(first, second):
    return next((i for i, (left, right) in enumerate(zip(first, second)) if left != right),
                min(len(first), len(second)))


def check_agreeing_works(actual, switched, steady, case):
    for index, (output, fixed, independent) in enumerate(zip(actual, switched, steady, strict=True), start=1):
        if fixed and fixed == independent:
            check(output == independent, f"{case} work {index}: previously correct PCM changed")


def pcm_distance(first, second):
    return sum((left - right) ** 2 for left, right in zip(first, second, strict=True))


def check_work_timing(actual, switched, steady, metadata, case):
    for index, (output, fixed, expected, row) in enumerate(zip(
        actual, switched, steady[9:], metadata, strict=True
    ), start=9):
        if not fixed or len(fixed) != len(expected):
            continue
        work = f"{case} work {index + 1}"
        if fixed == expected:
            check(output == expected, work + ": PCM moved between work timestamps")
            continue
        # 量子化1段以内で一致する対照は、workの一部分であっても別時刻のPCMを許さない。
        if all(abs(left - right) <= 1 for left, right in zip(fixed, expected, strict=True)):
            check(len(output) == len(expected) and all(
                abs(left - right) <= 1 for left, right in zip(output, expected, strict=True)
            ), work + ": PCM moved between work timestamps")
        elif is_quiet(expected):
            # 別のチャンネルに音があるフレームでは、波形が偶然ゼロを横切る位置を無音と見なさない。
            width = row[4]
            check(len(output) == len(expected), work + ": quiet PCM length changed")
            for start in range(0, len(expected), width):
                stop = start + width
                if not any(fixed[start:stop]) and not any(expected[start:stop]):
                    check(all(abs(sample) <= 1 for sample in output[start:stop]),
                          work + ": quiet PCM moved between work timestamps")
            if is_quiet(fixed):
                check(is_quiet(output), work + ": quiet PCM moved between work timestamps")
            else:
                # 静かな対照と切替版に残る残響は許し、他のworkの有音区間を区別する。
                check(pcm_energy(output) <= 4 * pcm_energy(fixed), work + ": quiet PCM moved between work timestamps")
        else:
            neighbors = steady[index - 1:index] + steady[index + 1:index + 2]
            adjacent = min((pcm_distance(expected, other) for other in neighbors if len(other) == len(expected)),
                           default=0)
            # 同時刻の対照間のRMS差が隣のworkとの差の1/4未満なら、時刻を識別できる。
            same_work = pcm_distance(fixed, expected)
            if 16 * same_work < adjacent:
                check(len(output) == len(expected) and pcm_distance(output, expected) <= 4 * same_work,
                      work + ": PCM moved between work timestamps")


def check_transition_pcm(baseline, patched, case, prefix, *, continuation=None, steady=None):
    reference = read_pcm(baseline, case)
    stable = read_pcm(baseline, prefix)[:sum(row[6] for row in rows(baseline, prefix)[:9])]
    pcm = read_pcm(patched, case)
    # 旧設定の先頭9 workのPCMと一致する範囲を保護する。
    # 無修正版の切替境界にある波形差まで必須にしない。
    end = matching_pcm_prefix(reference, stable)
    check(end >= rows(baseline, prefix)[0][6] and pcm[:end] == stable[:end],
          case + ": PCM regressed in the previously correct prefix")
    metadata = rows(patched, case)
    old_samples = sum(row[6] for row in metadata[:9])
    check(old_samples >= end, case + ": known old PCM was attributed to the new format")
    tail = pcm[old_samples:]
    following = metadata[9:]
    continuation = continuation or case
    reference_prefix_samples = sum(row[6] for row in rows(baseline, continuation)[:-len(following)])
    reference_end = reference_prefix_samples + sum(row[6] for row in following)
    reference_tail = read_pcm(baseline, continuation)[reference_prefix_samples:reference_end]
    steady_works = read_works(baseline, steady) if steady else None
    check_pcm_work_energy(tail, reference_tail, following, case,
                          steady=steady_works[9:] if steady_works is not None else None)
    if steady:
        check_work_timing(pcm_works(tail, following), read_works(baseline, case)[9:], steady_works, following, case)
    return tail, reference_tail, following


def check_tone_tracks(pcm, reference, tracks, case, *, rate=48000, skip=0, separation=None):
    frequencies = {frequency for track in tracks for frequency in track}
    width = len(tracks)
    for index, track in enumerate(tracks):
        channel = pcm[index::width]
        expected = reference[index::width]
        for frequency in track:
            wanted = tone_power(channel, frequency, rate, skip)
            source = tone_power(expected, frequency, rate, skip)
            adjacent = tone_power(channel, frequency + 110, rate, skip)
            check(wanted > 10 * adjacent and 100 * wanted >= source,
                  f"{case}: source tone {frequency} Hz missing from channel {index}")
            if separation:
                other = max(tone_power(channel, tone, rate, skip) for tone in frequencies - {frequency})
                check(wanted > separation * other, f"{case}: tone in wrong channel {index}")


def check_work_channel_order(tail, reference, metadata, tones, case, rate=48000, *, steady=None):
    tracks = tuple((frequency,) for frequency in tones)
    switched = pcm_works(reference, metadata)
    controls = pcm_works(reference, metadata) if steady is None else steady
    for index, (actual, expected, independent) in enumerate(zip(
        pcm_works(tail, metadata), switched, controls, strict=True
    ), start=10):
        if not is_quiet(expected) and not is_quiet(independent):
            check_tone_tracks(actual, expected, tracks, f"{case} work {index}", rate=rate, separation=100)


def pcm_works(pcm, metadata):
    start = 0
    for row in metadata:
        stop = start + row[6]
        yield pcm[start:stop]
        start = stop


def read_works(directory, case):
    return list(pcm_works(read_pcm(directory, case), rows(directory, case)))


def downmix_reference(native, channels, gains):
    divisor = max(map(sum, zip(*gains)))
    width = len(gains)
    mixed = []
    for samples in zip(*(native[slot::width] for slot in range(width)), strict=True):
        left = sum(value * gain[0] for value, gain in zip(samples, gains, strict=True))
        right = sum(value * gain[1] for value, gain in zip(samples, gains, strict=True))
        if channels == 1:
            mixed.append(int((left + right) / (2 * divisor)))
        else:
            mixed.extend((int(left / divisor), int(right / divisor)))
    return mixed


def pce4_downmix_reference(native, channels):
    return downmix_reference(native, channels, ((32768, 0), (0, 32768), (23170, 0), (0, 23170)))


def check_source_tones(observed, switched, expected, tracks, work):
    channels = len(tracks)
    for channel, frequencies in enumerate(tracks):
        fixed_pcm = switched[channel::channels]
        steady_pcm = expected[channel::channels]
        actual_pcm = observed[channel::channels]
        fixed_power = [tone_power(fixed_pcm, f, skip=0) for f in frequencies]
        steady_power = [tone_power(steady_pcm, f, skip=0) for f in frequencies]
        # 両対照で十分な電力のある音源だけを、この位置で保護する。
        fixed_floor = max(fixed_power) / 100
        steady_floor = max(steady_power) / 100
        for f, fixed, steady in zip(frequencies, fixed_power, steady_power, strict=True):
            if fixed > fixed_floor and steady > steady_floor:
                actual = tone_power(actual_pcm, f, skip=0)
                check(100 * actual >= min(fixed, steady),
                      f"{work}: source tone {f} Hz lost from channel {channel}")


def check_tail_sources(baseline, case, steady, tail, following, tracks):
    count = len(following)
    for i, (actual, switched, expected) in enumerate(zip(
        pcm_works(tail, following), read_works(baseline, case)[-count:],
        read_works(baseline, steady)[-count:], strict=True
    ), start=10):
        check_source_tones(actual, switched, expected, tracks, f"{case} work {i}")


def check_ordered_tones(observed, expected, switched, work, *, tones=(300, 520), rate=48000,
                        separation=2, require_level=True):
    width = len(tones)

    def powers(pcm, channel):
        measured = [tone_power(pcm[channel::width], frequency, rate, skip=0) for frequency in tones]
        tone = measured.pop(channel)
        return tone, max(measured)

    for ch in range(width):
        ref_tone, ref_other = powers(expected, ch)
        old_tone, old_other = powers(switched, ch)
        if ref_tone <= ref_other or old_tone <= old_other:
            continue
        actual, competitor = powers(observed, ch)
        if require_level:
            check(100 * actual >= min(ref_tone, old_tone), work + f": tone lost in channel {ch}")
        # 基準版の切替で得られた分離を上限にして、左右の逆転を検出する。
        check(actual > competitor and (actual >= separation * competitor
              or actual * old_other >= competitor * old_tone
              or actual * ref_other >= competitor * ref_tone),
              work + f": tone in wrong channel {ch}")


def check_mono_tones(observed, expected, work, switched=None):
    low, high = (tone_power(observed, f, skip=0) for f in (300, 520))
    ref_low, ref_high = (tone_power(expected, f, skip=0) for f in (300, 520))
    fixed_low, fixed_high = ref_low, ref_high
    if switched is not None:
        fixed_low, fixed_high = (tone_power(switched, f, skip=0) for f in (300, 520))
    check(100 * low >= min(ref_low, fixed_low) and 100 * high >= min(ref_high, fixed_high),
          work + ": a source tone was lost")
    # 固定上限からの許容範囲と、固定版で既に生じていた偏りの大きい方までを許す。
    check((low * ref_high <= 2 * high * ref_low or low * fixed_high <= high * fixed_low)
          and (high * ref_low <= 2 * low * ref_high or high * fixed_low <= low * fixed_high),
          work + ": mono source balance regressed")


def check_stereo_energy(observed, expected, work, *, independent=None):
    for channel in range(2):
        actual = pcm_energy(observed[channel::2])
        source = pcm_energy(expected[channel::2])
        if independent is not None:
            source = min(source, pcm_energy(independent[channel::2]))
        check(100 * actual >= source, work + f": stereo signal lost in channel {channel}")


def stereo_difference_energy(pcm):
    return sum((left - right) ** 2 for left, right in zip(pcm[::2], pcm[1::2]))


def check_ps_work_balance(tail, reference, metadata, case, channels, independent, fixed_switch=None):
    observed_works = pcm_works(tail, metadata)
    reference_works = pcm_works(reference, metadata)
    switch_works = fixed_switch if fixed_switch is not None else pcm_works(reference, metadata)
    for index, (observed, expected, switched, steady) in enumerate(
        zip(observed_works, reference_works, switch_works, independent, strict=True)
    ):
        if not observed:
            continue
        work = f"{case} work {index + 10}"
        if channels == 1:
            check_mono_tones(observed, expected, work)
        elif switched:
            check_stereo_energy(observed, switched, work)
            # PS切替直後の分離度は固定せず、両対照にある左右差の完全消失を検出する。
            if stereo_difference_energy(switched) and stereo_difference_energy(steady):
                check(stereo_difference_energy(observed) > 0, work + ": PS stereo difference was lost")
            if index > 0:
                check_ordered_tones(observed, steady, switched, work)
            else:
                check_source_tones(observed, switched, expected, ((300, 520),) * 2, work)
                # 最初のworkは、切替が落ち着いた末尾512フレームで左右を照合する。
                check_ordered_tones(observed[-1024:], steady[-1024:], switched[-1024:], work, separation=1)


def check_stereo_work_energy(tail, reference, metadata, case):
    def energies(pcm):
        left, right = pcm[::2], pcm[1::2]
        return (pcm_energy(left), pcm_energy(right), stereo_difference_energy(pcm))

    start = 0
    for index, row in enumerate(metadata):
        stop = start + row[6]
        actual = energies(tail[start:stop])
        expected = energies(reference[start:stop])
        # 左右それぞれの信号と左右差を保ち、無音と片側の複製を検出する。
        work = f"{case} work {index + 10}"
        check(all(100 * value >= source for value, source in zip(actual, expected)),
              work + ": a stereo signal was lost or duplicated")
        check_ordered_tones(tail[start:stop], reference[start:stop], reference[start:stop], work)
        start = stop


def check_eld_limit_changes(baseline, patched, name, samples):
    pending_eos = name + "_limit_pending_eos"
    check(read_pcm(patched, pending_eos) == read_pcm(baseline, name + "_prefix2")
          and rows(patched, pending_eos) == rows(baseline, pending_eos),
          pending_eos + ": unapplied ELDv2 limit interrupted the old output")
    steady_works = {}
    for channels, suffix in ((1, "_mono"), (2, "_normal")):
        steady = name + suffix
        steady_works[channels] = list(pcm_works(read_pcm(baseline, steady), rows(baseline, steady)))
    for old, new in ((1, 2), (2, 1)):
        case = f"{name}_limit{old}-{new}"
        prefix = f"{name}_prefix{old}"
        prefix_works = list(pcm_works(read_pcm(baseline, prefix), rows(baseline, prefix)))
        without_resend = None
        for suffix in ("", "_csd"):
            label = case + suffix
            observed = rows(patched, label)
            baseline_rows = rows(baseline, label)
            check(len(observed) == 22 and all(
                row[:6] == ref[:6] and row[7:] == ref[7:]
                for row, ref in zip(observed, baseline_rows, strict=True)
            ), label + ": ELDv2 work index/PTS/format changed")
            actual_works = list(pcm_works(read_pcm(patched, label), observed))
            original_works = pcm_works(read_pcm(baseline, label), baseline_rows)
            for index, (actual, fixed, expected) in enumerate(
                zip(actual_works, original_works, prefix_works + steady_works[new][9:], strict=True)
            ):
                work = f"{label} work {index + 1}"
                # 固定版で寸法が崩れていたworkだけは、当時の長さも許容する。
                check(len(actual) in (len(fixed), len(expected)), work + ": PCM length changed")
                if without_resend is not None and len(fixed) == len(expected):
                    check(actual == without_resend[index], work + ": repeated CSD changed PCM")
                if index < 9:
                    end = matching_pcm_prefix(fixed, expected)
                    check(actual[:end] == expected[:end], work + ": previously correct PCM changed")
                elif actual:
                    if new == 1:
                        check_mono_tones(actual, expected, work)
                    else:
                        reference = fixed or expected
                        check_stereo_energy(actual, reference, work)
                        check_ordered_tones(actual, expected, reference, work)
            without_resend = actual_works

    for alternate, suffix in [(False, "_return_limit"), (True, "_alternate_limits")]:
        label = name + suffix
        observed = rows(patched, label)
        original = rows(baseline, label)
        check(len(observed) == 22, label + ": ELDv2 work was lost")
        actual_works = pcm_works(read_pcm(patched, label), observed)
        fixed_works = pcm_works(read_pcm(baseline, label), original)
        for index, (row, fixed, actual, reference) in enumerate(
            zip(observed, original, actual_works, fixed_works, strict=True)
        ):
            mono = index % 2 == 1 if alternate else 9 <= index < 14
            channels, mask = (1, 0x4) if mono else (2, 0xC)
            work = f"{label} work {index + 1}"
            check(tuple(row[3:6]) == (48000, channels, mask) and row[:3] == fixed[:3],
                  work + ": output layout or PTS changed")
            check(row[6] in (channels * samples, fixed[6]), work + ": PCM length regressed")
            if reference:
                expected = steady_works[channels][index]
                if index < 9 and reference == expected:
                    check(actual == expected, work + ": previously correct PCM changed")
                if mono:
                    check_mono_tones(actual, expected, work, switched=reference)
                else:
                    check_stereo_energy(actual, reference, work)
                    check_ordered_tones(actual, expected, reference, work)
        check(sum(row[6] // row[4] for row in observed) >= sum(row[6] // row[4] for row in original),
              label + ": total PCM length regressed")


def check_low_delay_csd_changes(baseline, patched):
    reference_case = "eld_v2_switch_remove_sbr_8_8_eos"
    fixed_after = rows(baseline, reference_case)[9:22]
    check(len(fixed_after) == 13 and [row[3:7] for row in fixed_after] ==
          [row[3:7] for row in rows(patched, reference_case)[9:22]] and
          all(not is_quiet(pcm) for pcm in read_works(baseline, reference_case)[9:22]),
          reference_case + ": switching did not restore the fixed decoder format")
    eld_v2 = [f"eld_v2_switch_{change}_{old}_{new}"
              for change in ("remove_sbr", "add_sbr", "rate", "length")
              for old, new in ((8, 8), (2, 1), (1, 2))]
    eld = [f"eld_single_rate_to_{target}_{limit}" for target in ("eld", "ld") for limit in (1, 2, 8)]
    for label in eld_v2 + eld:
        if label in eld_v2:
            change, old, new = label.removeprefix("eld_v2_switch_").rsplit("_", 2)
            source, target = {
                "remove_sbr": ("eld_v2_sbr", "eld_v2"),
                "add_sbr": ("eld_v2", "eld_v2_sbr"),
                "rate": ("eld_v2_sbr44", "eld_v2_sbr"),
                "length": ("eld_v2_sbr", "eld_v2_sbr480"),
            }[change]
        else:
            _, _, _, _, target, old = label.split("_")
            source, target, new = "eld_single_rate", f"eld_single_rate_to_{target}", old
        prefix_name = f"{source}_prefix{old}"
        fresh_name = f"{target}_fresh{new}"
        prefix = read_works(baseline, prefix_name)
        prefix_meta = rows(baseline, prefix_name)
        steady = read_works(baseline, fresh_name)
        steady_meta = rows(baseline, fresh_name)
        for end in ("eos", "drain", "flush"):
            case = label + "_" + end
            actual = read_works(patched, case)
            metadata = rows(patched, case)
            if end != "flush":
                check(actual[:9] == prefix and metadata[:9] == prefix_meta,
                      case + ": old low-delay PCM, timing or format changed before CSD")
            if end != "drain":
                check(not actual[-1], case + ": empty EOS contained PCM")
                actual, metadata = actual[:-1], metadata[:-1]
            if label in eld and end != "flush":
                check(len(actual) == 9, case + ": audio was emitted without a new AU")
                continue
            index = 0 if end == "flush" else 9
            check(len(actual[index:]) == 13 and [row[3:] for row in metadata[index:]] ==
                  [row[3:] for row in steady_meta], case + ": resumed low-delay PCM format or length changed")
            check(actual[index:] == steady, case + ": resumed low-delay PCM differs from a fresh decoder")


def check_eld_v2_return(baseline, patched):
    for format_name in ("plain", "sbr"):
        for limit in (1, 2, 8):
            label = f"eld_v2_return_{format_name}_{limit}"
            control = "eld_v2" if format_name == "plain" else "eld_v2_sbr"
            prefix = read_works(baseline, f"{control}_prefix{limit}")
            prefix_meta = rows(baseline, f"{control}_prefix{limit}")
            steady = read_works(baseline, f"{control}_fresh{limit}")
            steady_meta = [row[3:] for row in rows(baseline, f"{control}_fresh{limit}")]
            lc_control = "front_mono" if limit == 1 else "front_normal"
            lc = read_works(baseline, lc_control)
            lc_meta = [row[3:] for row in rows(baseline, lc_control)]
            for between in (0, 1, 9):
                for end in ("audio_eos", "empty_eos", "drain"):
                    case = f"{label}_{between}_{end}"
                    pcm = read_works(patched, case)
                    metadata = rows(patched, case)
                    if end == "empty_eos":
                        check(not pcm[-1], case + ": empty EOS contained PCM")
                        pcm, metadata = pcm[:-1], metadata[:-1]
                    check(metadata[:9] == prefix_meta and pcm[:9] == prefix,
                          case + ": old ELDv2 PCM or format changed before LC")
                    start = 9 + between
                    check([row[3:] for row in metadata[9:start]] == lc_meta[:between],
                          case + ": intermediate LC format, completion or PCM length changed")
                    check(pcm[9:start] == lc[:between], case + ": intermediate LC PCM differs from a fresh decoder")
                    check([row[3:] for row in metadata[start:]] == steady_meta,
                          case + ": ELDv2 return format, completion or PCM length changed")
                    check(pcm[start:] == steady, case + ": ELDv2 return PCM differs from a fresh decoder")
    case = "eld_v2_return_plain_8_9_empty_eos"
    fixed_after = rows(baseline, case)[18:31]
    check(len(fixed_after) == 13 and [row[3:7] for row in fixed_after] ==
          [row[3:7] for row in rows(patched, case)[18:31]] and
          all(not is_quiet(pcm) for pcm in read_works(baseline, case)[18:31]),
          case + ": ELDv2 return did not restore the fixed decoder format")


def check_drc_after_eld_change(baseline, patched):
    old_pcm = (read_works(baseline, "eld_v2_sbr_prefix8") +
               read_works(baseline, "eld_v2_prefix8"))
    for level in (17, 23, 29):
        for mode in (1, 2):
            label = f"eld_drc_{level}_{mode}"
            for boundary in ("direct", "drain", "flush"):
                control = label + ("_fresh_light" if (level, mode, boundary) == (23, 1, "direct") else "_fresh")
                fresh = read_works(baseline, control)
                fixed_format = [row[3:] for row in rows(baseline, control)]
                case = label + "_" + boundary
                metadata = rows(patched, case)
                check(len(metadata) == (27 if boundary == "flush" else 45),
                      case + ": AAC-LC did not complete all work after ELDv2")
                prefix = rows(patched, label + "_before_flush") if boundary == "flush" else metadata[:18]
                plain_count = len(prefix) - 9
                check((1 <= plain_count <= 9 if boundary == "flush" else plain_count == 9) and
                      [tuple(row[3:7]) for row in prefix] == [(48000, 2, 0xC, 2048)] * 9 +
                      [(48000, 2, 0xC, 1024)] * plain_count,
                      case + ": ELDv2 PCM was not decoded before reopening")
                actual = read_works(patched, case)
                before = read_works(patched, label + "_before_flush") if boundary == "flush" else actual[:18]
                check(before == old_pcm[:len(prefix)],
                      case + ": returned ELDv2 PCM differs from standalone decode")
                check([row[3:] for row in metadata[-27:]] == fixed_format and
                      actual[-27:] == fresh,
                      case + ": AAC-LC DRC or PCM changed after reopening ELDv2")


def check_csd_limit_changes(baseline, patched):
    for name, prefix, steady, tones in (
        ("eld_v2_to_lc3", "eld_v2_sbr_prefix1", "fixed3_steady2", (300, 520, 740)),
        ("lc1_to_lc2", "rear1_normal", "front_normal", (300, 520)),
    ):
        metadata = rows(patched, name)
        check(len(metadata) == 22, name + ": CSD and limit did not complete all audio works")
        original = rows(baseline, name)
        check(all(row[:6] == ref[:6] and row[7:] == ref[7:]
                  for row, ref in zip(metadata, original, strict=True)),
              name + ": CSD and limit changed work index/PTS/format")
        actual_works = read_works(patched, name)
        fixed_works = read_works(baseline, name)
        prefix_rows = rows(baseline, prefix)
        check_agreeing_works(actual_works[:9], fixed_works[:9], read_works(baseline, prefix)[:9], name)
        for index, (actual, fixed) in enumerate(zip(actual_works[:9], fixed_works[:9], strict=True)):
            check(len(actual) in (len(fixed), prefix_rows[index][6]),
                  f"{name} work {index + 1}: length changed before CSD")
        old, reference = actual_works[8], fixed_works[8]
        check(100 * pcm_energy(old) * len(reference) >= pcm_energy(reference) * len(old)
              and any(old), name + ": last work before CSD lost its audio")
        for index, (actual, fixed, expected) in enumerate(zip(
            actual_works[9:], fixed_works[9:], read_works(baseline, steady)[9:], strict=True
        ), start=10):
            if fixed:
                work = f"{name} work {index}"
                check(len(actual) == len(fixed), work + ": PCM length changed")
                check_stereo_energy(actual, fixed, work)
                check_ordered_tones(actual, expected, fixed, work)
                check_source_tones(actual, fixed, expected, (tones,) * 2, work)


def check_csd_boundaries(baseline, patched):
    def audio_rows(case):
        return [tuple(row[3:7]) for row in rows(patched, case) if row[6]]

    def lc_format(rate, limit):
        channels = min(limit, 2)
        return rate, channels, 0x4 if channels == 1 else 0xC, 1024 * channels

    def check_continuation(case, independent, *, skip_old=9, rate=48000, stereo=False):
        actual = [work for work in read_works(patched, case)[skip_old:] if work]
        for index, (work, control) in enumerate(zip(actual, independent[9:], strict=True), start=10):
            name = f"{case} AU {index}"
            check(len(work) == len(control), name + ": PCM length differs from standalone decode")
            if is_quiet(control):
                if rate == 44100:
                    check(is_quiet(work), name + ": audio leaked into the quiet PCM interval")
                continue
            check(100 * pcm_energy(work) >= pcm_energy(control), name + ": new PCM lost")
            if stereo:
                check_ordered_tones(work, control, control, name, rate=rate)

    lc44100 = {width: read_works(baseline, f"front44100_steady{width}") for width in (1, 2)}
    stereo48 = read_works(baseline, "front_normal")
    mono48 = read_works(baseline, "front_mono")
    pce3_steady = read_works(baseline, "pce3_steady2")
    pce_reference = read_works(baseline, "pce4_normal")
    pce_stereo = [pce4_downmix_reference(work, 2) for work in pce_reference]
    implicit_ps = {1: read_works(baseline, "implicit_ps_empty_limit2_2"),
                   2: read_works(baseline, "implicit_ps_normal")}

    def check_ps_audio_resume(case, independent, previous):
        observed = [work for work in read_works(patched, case) if work]
        check(observed[:8] == previous[:8], case + ": unchanged PS prefix was modified")
        check(any(observed[8]), case + ": old PS PCM lost at the CSD boundary")
        # ASC再適用直後はSBRの再検出による波形差を許し、独立対照の音量と継続後の信号を保つ。
        check_continuation(case, independent)
        for index in range(8, 11):
            check_stereo_energy(observed[index], independent[index], f"{case} AU {index + 1}")
        for index in range(11, 22):
            check(64 * pcm_distance(observed[index], independent[index]) <= pcm_energy(independent[index]),
                  f"{case} AU {index + 1}: continued PS waveform differs from standalone decode")

    check_ps_audio_resume("implicit_ps_same", implicit_ps[2], implicit_ps[2])

    for limit in range(2, 9):
        for old, new in ((limit, 1), (1, limit)):
            case = f"lc_rate_limit{old}-{new}"
            check(audio_rows(case) == [lc_format(48000, old)] * 9 + [lc_format(44100, new)] * 13,
                  case + ": rate and output limit changed the wrong works")
            old_pcm = mono48 if old == 1 else stereo48
            check(read_works(patched, case)[:9] == old_pcm[:9], case + ": old PCM changed at the CSD boundary")
            width = min(new, 2)
            check_continuation(case, lc44100[width], rate=44100, stereo=width == 2)
        if limit >= 3:
            case = f"pce3_to_front_limit2-{limit}"
            check(audio_rows(case) == [lc_format(48000, 2)] * 22,
                  case + ": previous CSD inflated the new stream width")
            check(read_works(patched, case)[:9] == pce3_steady[:9], case + ": old PCE PCM changed at the CSD boundary")
            check_continuation(case, stereo48, stereo=True)

    def pce_control(case, count):
        check([tuple(row[3:7]) for row in rows(patched, case)] == [lc_format(48000, 2)] * count,
              case + ": standalone PCE downmix changed the output geometry")
        return read_works(patched, case)

    for transport in ("raw", "adts"):
        controls = [pce_control(f"pce_mix_change_{layout}_{transport}_steady", 22) for layout in range(9)]
        for layout, steady in enumerate(controls):
            label = f"pce_mix_change_{layout}_{transport}"
            prefix = pce_control(label + "_prefix", 9)
            check(prefix == steady[:9] and any(steady[8]),
                  label + ": old PCE PCM or boundary signal lost")
            check(not is_quiet(steady[9]), label + ": steady decode has no boundary signal")
            for next_layout, reference in enumerate(controls):
                case = f"{label}_to_{next_layout}"
                check(audio_rows(case) == [lc_format(48000, 2)] * 22,
                      case + ": PCE downmix changed the output geometry")
                actual = read_works(patched, case)
                check(actual[:9] == steady[:9],
                      case + ": old PCM was mixed with the new PCE layout")
                check(actual[9:] == reference[9:],
                      case + ": new PCM differs from the independent layout")

    for transport in ("raw", "adts"):
        case = f"pce_mix_{transport}_rotating"
        names = (["pce_mix_raw_tone_0", "custom_pce_side_3", "custom_pce_all_front_3"]
                 if transport == "raw" else [f"pce_mix_adts_tone_{layout}" for layout in range(3)])
        references = [pce_control(name, 22) for name in names]
        expected = [references[0 if index < 9 else (index - 8) % len(references)][index]
                    for index in range(22)]
        check(audio_rows(case) == [lc_format(48000, 2)] * 22,
              case + ": successive PCE changes altered the output geometry")
        check(read_works(patched, case) == expected,
              case + ": successive PCE changes mixed PCM with the wrong layout")

    drain_cases = sorted(baseline.glob("implicit_lc_drain_*.csv"))
    check(len(drain_cases) == 120, "missing non-EOS AAC drain comparisons")
    for expected in drain_cases:
        case = expected.stem
        # 固定版の3/4chマスクは、復号結果と一致する既存のCDD向けマスクで照合する。
        fixed = fixed_he_rows(baseline, case)
        observed = rows(patched, case)
        check(observed == fixed and read_works(patched, case) == read_works(baseline, case),
              case + ": a repeated ASC after a non-EOS drain did not restore LC")

    for case, prefix, old_independent, new_rate, independent in (
        ("lc_rate", "front_csd_prefix2", stereo48, 44100, lc44100[2]),
        ("pce3_to_front", "pce3_prefix2", pce3_steady, 48000, stereo48),
        ("front_to_pce4", "front_csd_prefix2", stereo48, 48000, pce_stereo),
    ):
        check(read_works(patched, prefix) == old_independent[:9] and
              audio_rows(prefix) == [lc_format(48000, 2)] * 9,
              prefix + ": old PCM or format differs from standalone decode")
        for ending in ("eos", "drain"):
            name = f"{case}_csd_{ending}"
            check(audio_rows(name) == [lc_format(48000, 2)] * 9
                  and read_pcm(patched, name) == read_pcm(patched, prefix), name + ": CSD changed old PCM")
        name = f"{case}_csd_resume"
        check(audio_rows(name) == [lc_format(new_rate, 2)] * 13,
              name + ": format changed on resume after CSD")
        check_continuation(name, independent, skip_old=0, rate=new_rate, stereo=True)

    for limit in range(2, 9):
        prefix_name = f"implicit_extension_prefix_0_{limit}"
        fixed_prefix = read_works(baseline, prefix_name)
        for new in (1, limit):
            for ending in ("audio", "eos", "drain"):
                label = f"implicit_ps_resend{limit}-{new}_{ending}"
                reference = prefix_name if new == limit and ending == "drain" else label
                case = label + "_csd"
                check(audio_rows(case) == audio_rows(reference), case + ": same ASC changed the work format")
                old_count = 8 if ending == "audio" else 9
                for name in (case, reference):
                    check(read_works(patched, name)[:old_count] == fixed_prefix[:old_count],
                          name + ": old PS PCM differs from standalone decode")
                check(any(read_works(patched, case)[8]), case + ": same ASC silenced the last old work")
                if ending == "audio" and new == limit:
                    check_ps_audio_resume(case, implicit_ps[2], read_works(patched, reference))
                else:
                    check(read_pcm(patched, case) == read_pcm(patched, reference),
                          case + ": same ASC changed PCM at termination or limit change")
                    if ending == "audio":
                        check_continuation(case, implicit_ps[1])


def check_pce_recovery_and_mixing(baseline, patched):
    reference = read_works(baseline, "pce4_normal")
    for limit in (1, 2, 3):
        width = min(limit, 2)
        for suffix in ("", "_adts"):
            case = f"pce4_bad_first{limit}{suffix}"
            metadata = rows(patched, case)
            output = read_works(patched, case)
            check(len(output) == 23 and not output[0] and not output[-1], case + ": first AU or EOS produced PCM")
            check(all(tuple(row[3:7]) == (48000, width, 0x4 if width == 1 else 0xC, 1024 * width)
                      for row in metadata[1:-1]), case + ": did not recover output format")
            for index in range(1, 22):
                check(output[index] == pce4_downmix_reference(reference[index], width),
                      f"{case}: AU {index + 1} did not recover the known PCM")

    front = read_works(baseline, "front_normal")
    rear = read_works(baseline, "rear2_normal")
    tone_sources = {300: (front, 0), 520: (front, 1), 740: (rear, 0), 960: (rear, 1)}
    for name, mask, native_tones in (
        ("sce_cpe", 0xCC, (300, 520, 740, 960)),
        ("cpe_sce", 0xCC, (300, 520, 740, 960)),
        ("all_sce", 0xCC, (300, 520, 740, 960)),
        ("all_front", 0x30C, (740, 960, 300, 520)),
        ("side", 0x180C, (300, 520, 740, 960)),
        ("center_back", 0xD0, (300, 740, 960)),
    ):
        native_case = f"custom_pce_{name}_8"
        native = read_works(patched, native_case)
        num_channels = len(native_tones)
        tracks = ((300, 740), (300, 960)) if num_channels == 3 else ((300, 740), (520, 960))
        for limit in (1, 2, 3, 8):
            case = f"custom_pce_{name}_{limit}"
            width = num_channels if limit >= num_channels else min(limit, 2)
            expected_mask = {1: 0x4, 2: 0xC, num_channels: mask}[width]
            metadata = rows(patched, case)
            check(len(metadata) == 22 and all(
                tuple(row[3:7]) == (48000, width, expected_mask, 1024 * width) for row in metadata
            ), case + ": PCE output format or work length changed")
            for index, (output, source) in enumerate(zip(read_works(patched, case), native, strict=True)):
                work = f"{case} AU {index + 1}"
                if index < 2:
                    check(is_quiet(output), work + ": audio leaked into the quiet startup")
                    continue
                if width == num_channels:
                    check(output == source, work + ": output changed at native width")
                    check_tone_tracks(output, source, tuple((tone,) for tone in native_tones), work, separation=100)
                    for slot, tone in enumerate(native_tones):
                        independent, channel = tone_sources[tone]
                        wanted = tone_power(output[slot::width], tone, skip=0)
                        control = tone_power(independent[index][channel::2], tone, skip=0)
                        check(100 * wanted >= control, work + f": independent {tone} Hz level was lost")
                    continue
                expected = tracks if width == 2 else (native_tones,)
                for channel, tones in enumerate(expected):
                    for tone in native_tones:
                        actual = tone_power(output[channel::width], tone, skip=0)
                        native_channel = native_tones.index(tone)
                        control = tone_power(source[native_channel::num_channels], tone, skip=0)
                        condition = 100 * actual >= control if tone in tones else 100 * actual < control
                        check(condition, f"{case} AU {index + 1}: {tone} Hz mapped incorrectly to channel {channel}")


def fixed_he_rows(directory, case):
    masks = {3: 0x1C, 4: 0x41C}
    return [row[:5] + [masks.get(row[4], row[5])] + row[6:] for row in rows(directory, case)]


def fixed_he_work_format(directory, case):
    return [tuple(row[3:]) for row in fixed_he_rows(directory, case)]


def work_format(directory, case):
    return [tuple(row[3:]) for row in rows(directory, case)]


def check_continuing_implicit_he(baseline, patched):
    for prefix, max_channels in (("implicit_he_c", 6), ("implicit_he_pce_c", 2)):
        for channels in range(1, max_channels + 1):
            for limit in (1, 2, 8):
                for ending in range(3):
                    stem = f"{prefix}{channels}_l{limit}_e{ending}_r"
                    steady = read_pcm(patched, stem + "0")
                    control = fixed_he_work_format(baseline, stem + "0")
                    check(steady == read_pcm(baseline, stem + "0"), stem + ": steady HE control changed")
                    check(work_format(patched, stem + "0") == control,
                          stem + ": steady HE work format differs from fixed reference")
                    positions = (2, 3, 9) if max_channels == 2 or (channels == 2 and limit == 2) else (2,)
                    for position in positions:
                        case = stem + str(position)
                        check(read_pcm(patched, case) == steady, case + ": CSD interrupted continued HE audio")
                        check(work_format(patched, case) == control,
                              case + ": CSD changed HE work format or completion")

    for channels in (1, 2):
        for limit in (1, 2, 8):
            case = f"implicit_he_pce_tag_c{channels}_l{limit}"
            control = f"implicit_he_pce_c{channels}_l{limit}_e1_r0"
            check(rows(patched, case)[-1][6] == 0, case + ": EOS work contained PCM")
            check([row[3:] for row in rows(patched, case)] == [row[3:] for row in rows(baseline, control)],
                  case + ": tag restore changed work format or completion")
            check(read_pcm(patched, case) == read_pcm(baseline, control),
                  case + ": tag change or restoration interrupted HE audio")


def check_implicit_he_reconfiguration(baseline, patched):
    for kind in range(7):
        for pce in ("", "_pce") if kind <= 2 else ("",):
            for adts in ("", "_adts"):
                for limit in (1, 2, 8):
                    for ending in range(3):
                        stem = f"implicit_he_late_{kind}{pce}{adts}_{limit}_{ending}_"
                        control = read_pcm(baseline, stem + "0")
                        expected = fixed_he_work_format(baseline, stem + "0")
                        for position in (1, 2, 3, 9):
                            case = stem + str(position)
                            check(read_pcm(patched, case) == control,
                                  case + ": late CSD interrupted HE after flush")
                            check(work_format(patched, case) == expected,
                                  case + ": late CSD changed HE work format or completion")

        for limit in (1, 2, 8):
            for ending in range(3):
                stem = f"implicit_he_equivalent_{kind}_{limit}_{ending}_"
                reference = stem + "ref" if kind == 0 else f"implicit_he_c{kind}_l{limit}_e{ending}_r0"
                control = read_pcm(baseline, reference)
                expected = fixed_he_work_format(baseline, reference)
                for variant in range(9 if kind <= 2 else 3):
                    case = stem + str(variant)
                    check(read_pcm(patched, case) == control, case + ": equivalent ASC interrupted HE")
                    check(work_format(patched, case) == expected,
                          case + ": equivalent ASC changed HE work format or completion")

    for channels, limit in ((2, 1), (3, 8), (4, 1), (4, 2)):
        for suffix in ("", "_adts"):
            for damaged in (1, 2):
                case = f"implicit_bad_new_limit_{channels}_{limit}_{damaged}{suffix}"
                width = min(channels, limit)
                fmt = (48000, width, {1: 0x4, 2: 0xC, 3: 0x1C}[width], 2048 * width)
                metadata = rows(patched, case)
                old_width = 4 if channels == 4 else 2
                old_fmt = (48000, old_width, 0x41C if old_width == 4 else 0xC, 2048 * old_width)
                work_pcm = read_works(patched, case)
                check([tuple(row[3:7]) for row in metadata[:9]] == [old_fmt] * 9
                      and not is_quiet(work_pcm[8])
                      and work_pcm[:9] == read_works(
                          patched, f"implicit_bad_new_limit_{channels}_{1 if channels == 4 else limit}_{damaged}{suffix}_fixed"
                      )[:9],
                      case + ": original HE limit or old PCM changed against fixed-cap control")
                check([tuple(row[3:7]) for row in metadata[9:-1]] == [fmt] * 6 and metadata[-1][6] == 0,
                      case + ": damaged HE work retained the old channel limit")
                restored = work_pcm[9 + damaged:-1]
                fixed = read_works(patched, f"implicit_he_c{channels}_l{limit}_e1_r0")
                tracks = {
                    (2, 1): ((300, 520),),
                    (3, 8): ((300,), (520,), (740,)),
                    (4, 1): ((300, 520, 740, 960),),
                    (4, 2): ((300, 740, 960), (520, 740, 960)),
                }[channels, limit]
                for index, pcm in enumerate(restored, start=10 + damaged):
                    for channel in range(width):
                        check(not is_quiet(pcm[channel::width]),
                              f"{case} AU {index}: HE did not recover on channel {channel}")
                    check_tone_tracks(pcm, fixed[index - 1], tracks, f"{case} AU {index}",
                                      separation=100 if width == 3 else None)
                    if width == 2:
                        left, right = pcm[::width], pcm[1::width]
                        check(tone_power(left, 300, skip=0) > 100 * tone_power(left, 520, skip=0)
                              and tone_power(right, 520, skip=0) > 100 * tone_power(right, 300, skip=0),
                              f"{case} AU {index}: restored left/right separation was lost")


def check_pending_pce_after_flush(baseline, patched):
    for kind in range(3):
        for limit in (1, 2, 8):
            width = min(limit, 2)
            for transport in ("raw", "adts"):
                for drain in ("", "_drain"):
                    case = f"pce_accepted_before_flush_{kind}_{limit}_{transport}{drain}"
                    control = (f"pce_accepted_before_flush_{kind}_{min(limit, 2)}_raw"
                               if limit == 1 or kind == 1 else case)
                    actual = read_works(patched, case)
                    reference = read_works(baseline, control)
                    check(work_format(patched, case) == work_format(baseline, control),
                          case + ": restoring PCE after flush changed format or work length")
                    check(len(actual) == 14 and not actual[-1], case + ": resumed HE or EOS work missing")
                    for index, (pcm, fixed) in enumerate(zip(actual[:-1], reference[:-1], strict=True), start=1):
                        for channel in range(width):
                            level = pcm_energy(pcm[channel::width])
                            control = pcm_energy(fixed[channel::width])
                            check(100 * level >= control and not is_quiet(pcm[channel::width]),
                                  f"{case} AU {index}: accepted PCE was lost on channel {channel}")
                        if kind != 1 and width == 2:
                            work = f"{case} AU {index}"
                            check(100 * stereo_difference_energy(pcm) >= stereo_difference_energy(fixed),
                                  work + ": resumed stereo separation was lost")
                            swapped = [sample for pair in zip(pcm[1::2], pcm[::2], strict=True) for sample in pair]
                            check(pcm_distance(pcm, fixed) < pcm_distance(swapped, fixed),
                                  work + ": resumed stereo channels are reversed")


def check_height_pce(baseline, patched):
    for layout, channels in (("3", 3), ("4", 4), ("3_split_front", 3)):
        for limit in range(1, channels):
            for transport in ("raw", "adts"):
                for ending in range(3):
                    case = f"pce_bottom_back_{layout}_{limit}_{transport}_{ending}"
                    control = (f"pce_bottom_back_{layout}_{limit}_raw_{int(ending == 1)}"
                               if layout == "3_split_front" else
                               f"pce_bottom_back_{layout}_{min(limit, 2)}_{transport}_{ending}")
                    check(work_format(patched, case) == work_format(baseline, control),
                          case + ": lower rear downmix changed format or work length")
                    if layout == "3_split_front":
                        # 固定版が落とす300 Hzは合否から外し、固定版で残る音と先頭の無音を守る。
                        works = read_works(patched, case)
                        fixed = read_works(baseline, control)
                        check(all(is_quiet(work) for work in works[:2]), case + ": lower PCE pre-roll contains audio")
                        tracks = ((740, 960),) if limit == 1 else ((740, 960), (960,))
                        for index in range(2, 22):
                            check_tone_tracks(works[index], fixed[index], tracks, f"{case} AU {index + 1}")
                    else:
                        reference = read_pcm(baseline, control)
                        check(not is_quiet(reference) and read_pcm(patched, case) == reference,
                              case + ": lower rear downmix did not preserve the fixed decoder audio")

    front = read_works(baseline, "front_normal")
    rear = read_works(baseline, "rear2_normal")
    fixed_tones = {300: (front, 0), 520: (front, 1), 740: (rear, 0), 960: (rear, 1), 1180: (rear, 0)}
    for prefix in ("pce_height_", "pce_height_top_bottom_raw_", "pce_height_top_bottom_adts_",
                   "pce_height_bottom_bottom_raw_", "pce_height_bottom_bottom_adts_"):
        mixed_back = prefix != "pce_height_"
        for ending in range(3):
            for tone, other in ((740, 1180), (1180, 740)):
                native = f"{prefix}4_{ending}_{tone}"
                mixed = f"{prefix}3_{ending}_{tone}"
                native_mask = 0 if mixed_back else 0x840C
                for case, geometry in ((native, (48000, 4, native_mask, 4096)),
                                       (mixed, (48000, 2, 0xC, 2048))):
                    metadata = rows(patched, case)
                    check([tuple(row[3:7]) for row in metadata if row[6]] == [geometry] * 22,
                          case + ": height output format or channel limit changed")
                original = read_works(patched, native)
                compact = read_works(patched, mixed)
                check(all(is_quiet(work) for work in original[:2] + compact[:2]),
                      mixed + ": pre-roll audio leaked into the quiet first two AUs")
                native_tones = (300, 520, tone, 960) if mixed_back else (300, 520, 960, tone)
                for index in range(2, 22):
                    work = f"{mixed} AU {index + 1}"
                    source = original[index]
                    reference = []
                    for slot, frequency in enumerate(native_tones):
                        independent, channel = fixed_tones[frequency]
                        # 1180 Hzの試験音は、740 Hzの対照音と同じ振幅で生成する。
                        control_hz = 740 if frequency == 1180 else frequency
                        expected = tone_power(independent[index][channel::2], control_hz, skip=0)
                        signal = source[slot::4]
                        power = tone_power(signal, frequency, skip=0)
                        reference.append(power)
                        rival = max(tone_power(signal, other_tone, skip=0)
                                    for other_tone in native_tones if other_tone != frequency)
                        check(100 * power >= expected and power > 100 * rival,
                              f"{native} AU {index + 1}: independent {frequency} Hz level or position lost")
                    for channel, (own, opposite) in enumerate(((300, 520), (520, 300))):
                        pcm = compact[index][channel::2]
                        for frequency in (own, 960, tone):
                            slot = native_tones.index(frequency)
                            check(100 * tone_power(pcm, frequency, skip=0) >= reference[slot],
                                  f"{work}: {frequency} Hz missing on channel {channel}")
                        check(tone_power(pcm, own, skip=0) > 100 * tone_power(pcm, opposite, skip=0),
                              f"{work}: left and right no longer separated on channel {channel}")
                        check(tone_power(pcm, tone, skip=0) > 10 * tone_power(pcm, other, skip=0),
                              f"{work}: front-height signal has the wrong frequency on channel {channel}")


def check_lower_pce(baseline, patched):
    front = read_works(baseline, "front_normal")
    rear = read_works(baseline, "rear2_normal")
    center, left, right = (23170, 23170), (23170, 0), (0, 23170)
    layouts = []
    for layout in ("cpe_top", "cpe_bottom", "sce_top", "sce_bottom"):
        for suffix, tone in (("", 300), ("_shift", 1180)):
            layouts.append((layout + suffix, (tone, 520, 740, 960), (center, left, right, center), (3,)))
    for position in ("back", "side"):
        for height in ("normal", "top", "bottom"):
            front_gain = 32768 if height == "normal" else 23170
            layouts.append((f"{position}_pair_{height}", (300, 520, 740, 960),
                            ((front_gain, 0), (0, front_gain), left, right), (3,)))
        for height in ("top", "bottom"):
            layouts.append((f"{position}_3_{height}", (300, 520, 740), (center, left, right), (1, 2)))
    for position, tones in (("first", (300, 520, 960, 740)), ("last", (300, 520, 740, 960))):
        layouts.append((f"mixed_back_floor_{position}", tones,
                        ((32768, 0), (0, 32768), center, center), (1, 2, 3)))

    for layout, tones, gains, limits in layouts:
        channels = len(tones)
        for transport in ("raw", "adts"):
            for ending in range(3):
                native = f"pce_lower_{layout}_{channels}_{transport}_{ending}"
                check([tuple(row[3:7]) for row in rows(patched, native) if row[6]] ==
                      [(48000, channels, 0, 1024 * channels)] * 22,
                      native + ": lower PCE native output geometry changed")
                original = read_works(patched, native)[:22]
                check(all(is_quiet(work) for work in original[:2]), native + ": lower PCE pre-roll contains audio")
                for index, pcm in enumerate(original[2:], start=2):
                    control = {300: front[index][::2], 520: front[index][1::2],
                               740: rear[index][::2], 960: rear[index][1::2]}
                    for slot, hz in enumerate(tones):
                        source = pcm[slot::channels]
                        level = tone_power(source, hz, skip=0)
                        source_hz = 300 if hz == 1180 else hz
                        threshold = tone_power(control[source_hz], source_hz, skip=0)
                        check(100 * level >= threshold and all(
                            level > 100 * tone_power(source, other, skip=0) for other in tones if other != hz
                        ), f"{native} AU {index + 1}: {hz} Hz missing or out of order")
                for limit in limits:
                    mixed = f"pce_lower_{layout}_{limit}_{transport}_{ending}"
                    width = min(limit, 2)
                    geometry = (48000, width, 0x4 if width == 1 else 0xC, 1024 * width)
                    check([tuple(row[3:7]) for row in rows(patched, mixed) if row[6]] == [geometry] * 22,
                          mixed + ": lower PCE downmix output geometry changed")
                    output = read_works(patched, mixed)[:22]
                    check(all(is_quiet(work) for work in output[:2]), mixed + ": lower PCE pre-roll contains audio")
                    for n, (pcm, compact) in enumerate(zip(original, output, strict=True), start=1):
                        expected = downmix_reference(pcm, width, gains)
                        check(compact == expected, f"{mixed} AU {n}: lower PCE fold lost or moved a source")


def check_implicit_lc_boundaries(baseline, patched):
    for family in ("he", "ps"):
        for pce in ("", "_pce"):
            for adts in ("", "_adts"):
                name = f"implicit_lc_raise_{family}{pce}{adts}"
                old = read_works(baseline, name + "_before")
                control = [row[3:] for row in rows(baseline, name + "_before")]
                level = [pcm_energy(work) for work in old]
                check(len(old) == 9 and 0 < 16 * level[-1] < max(level),
                      name + ": fixed reference did not have a quiet tail after the pulse")
                for ending in range(3):
                    reference = f"implicit_lc_raise_he{pce}{adts}_lc_{ending}"
                    resumed = read_works(baseline, reference)
                    resumed_format = [row[3:] for row in rows(baseline, reference)]
                    for limit in range(2, 9):
                        case = f"{name}_{limit}_{ending}"
                        pcm = read_works(patched, case)
                        fmt = [row[3:] for row in rows(patched, case)]
                        check(fmt[:9] == control and pcm[:9] == old,
                              case + ": new limit changed the pending mono PCM")
                        check(fmt[9:] == resumed_format and pcm[9:] == resumed,
                              case + ": resumed LC changed at the new limit")

    for kind in range(7):
        for pce in ("", "_pce") if kind <= 2 else ("",):
            for adts in ("", "_adts"):
                for limit in (1, 2, 8):
                    for ending in range(3):
                        name = f"implicit_lc_flush_{kind}{pce}{adts}_{limit}_{ending}"
                        reference = fixed_he_rows(baseline, name)
                        observed = rows(patched, name)
                        check(observed == reference, name + ": first LC work or later format changed after flush")
                        check(read_pcm(patched, name) == read_pcm(baseline, name),
                              name + ": LC PCM changed after flush")


def check_implicit_to_explicit_sbr(baseline, patched):
    for source, targets in ((0, (0, 1)), (1, (0, 1)), (2, (2,))):
        for old_limit in range(1, 9):
            prefix = f"implicit_extension_prefix_{source}_{old_limit}"
            old_pcm = read_pcm(patched, prefix)
            old_format = [row[3:] for row in rows(patched, prefix)]
            fixed_old = read_works(baseline, prefix)
            check(len(old_format) == 9 and len(fixed_old) == 9 and not is_quiet(fixed_old[-1]),
                  prefix + ": standalone old work 9 did not contain audio")
            check(old_pcm == read_pcm(baseline, prefix)
                  and old_format == [row[3:] for row in rows(baseline, prefix)],
                  prefix + ": standalone old PCM or format changed")
            for target in targets:
                new_limits = (1,) if old_limit == 1 else range(2, 9)
                for new_limit in new_limits:
                    case = f"implicit_to_explicit_{source}_{old_limit}_{target}_{new_limit}"
                    for ending in ("drain", "eos", "flush_before"):
                        name = case + "_" + ending
                        metadata = rows(patched, name)
                        check([row[3:] for row in metadata[:9]] == old_format,
                              name + ": old work format or completion changed")
                        check(len(metadata) == (10 if ending == "eos" else 9)
                              and (ending != "eos" or metadata[-1][6] == 0),
                              name + ": did not finish all old works and the terminal operation")
                        check(read_pcm(patched, name) == old_pcm, name + ": original delayed PCM changed")
                    name = case + "_flush"
                    metadata = rows(patched, name)
                    width = min(new_limit, 2)
                    geometry = (48000, width, 0x4 if width == 1 else 0xC, width * 2048)
                    check([tuple(row[3:7]) for row in metadata[:-1]] == [geometry] * 13
                          and metadata[-1][6] == 0, name + ": explicit extension did not resume")
                    fixed_name = f"explicit_extension_resume_{target}_{new_limit}"
                    check([row[3:] for row in metadata] == [row[3:] for row in rows(baseline, fixed_name)]
                          and read_pcm(patched, name) == read_pcm(baseline, fixed_name),
                          name + ": resumed PCM or format differs from standalone decode")


def check_restored_aac_core(baseline, patched):
    dual_pcm = read_works(baseline, "dual_sce")

    def old_works(case, boundary, tail_length):
        if boundary == "flush":
            return read_works(patched, case + "_before"), rows(patched, case + "_before")
        return read_works(patched, case)[:-tail_length], rows(patched, case)[:-tail_length]

    def check_dual_tones(work, source, width, name):
        if width == 2:
            check_ordered_tones(work, source, source, name, tones=(440, 1100), separation=100)
        else:
            mono = [(left + right) // 2 for left, right in zip(source[::2], source[1::2], strict=True)]
            check_tone_tracks(work, mono, ((440, 1100),), name)

    for boundary in ("direct", "flush", "drain"):
        for limit in range(1, 9):
            case = f"dual_sce_restore_{boundary}{limit}"
            width = min(limit, 2)
            metadata = rows(patched, case)
            tail = read_works(patched, case)[-17:-1]
            fmt = (48000, width, 0x4 if width == 1 else 0xC, 1024 * width)
            check([tuple(row[3:7]) for row in metadata[-17:-1]] == [fmt] * 16
                  and metadata[-1][6] == 0, case + ": restored PCE or EOS format changed")
            before, old_format = old_works(case, boundary, 17)
            check(len(before) >= 7 and all(tuple(row[3:7]) == fmt for row in old_format),
                  case + ": previous tagged configuration did not return correctly")
            for index, work in enumerate(before):
                check_dual_tones(work, dual_pcm[index], width, f"{case} old AU {index + 1}")
            for index, work in enumerate(tail):
                check_dual_tones(work, dual_pcm[index], width, f"{case} restored AU {index + 1}")

        for name, width in (("ps", 1), ("he_mono", 1), ("he_stereo", 2)):
            case = f"implicit_{name}_to_lc_{boundary}"
            metadata = rows(patched, case)
            resumed = read_works(patched, case)[-17:-1]
            standalone = read_works(baseline, f"lc{width}_normal")[:16]
            fmt = (24000, width, 0x4 if width == 1 else 0xC, 1024 * width)
            check([tuple(row[3:7]) for row in metadata[-17:-1]] == [fmt] * 16
                  and metadata[-1][6] == 0, case + ": reused ASC did not restore 24 kHz LC")
            check(resumed == standalone, case + ": restored LC PCM differs from the plain LC reference")
            before, old_format = old_works(case, boundary, 17)
            ref_case = "implicit_ps_normal" if name == "ps" else f"implicit_he_c{width}_l2_e0_r0"
            check(len(before) >= 3 and all(tuple(row[3:7]) == (48000, 2, 0xC, 4096) for row in old_format),
                  case + ": old HE or PS format changed")
            for index, (work, reference) in enumerate(zip(before, read_works(baseline, ref_case))):
                if not is_quiet(reference):
                    check_stereo_energy(work, reference, f"{case} old AU {index + 1}")

    front = read_works(baseline, "front_normal")
    rear = read_works(baseline, "rear2_normal")
    for location in ("back", "side"):
        for limit in (1, 2, 3):
            for boundary in ("raise", "flush", "stereo"):
                case = f"pce_no_mask_{location}_{boundary}{limit}"
                metadata = rows(patched, case)
                tail = read_works(patched, case)[-14:-1]
                previous_width = min(limit, 2)
                width = previous_width if boundary == "stereo" else 4
                mask = {1: 0x4, 2: 0xC, 4: 0}[width]
                fmt = (48000, width, mask, 1024 * width)
                check([tuple(row[3:7]) for row in metadata[-14:-1]] == [fmt] * 13
                      and metadata[-1][6] == 0, case + ": continued output or EOS has the wrong format")
                before, old_format = old_works(case, boundary, 14)
                old_fmt = (48000, previous_width, 0x4 if previous_width == 1 else 0xC, 1024 * previous_width)
                check(len(before) >= 7 and all(tuple(row[3:7]) == old_fmt for row in old_format)
                      and all(not any(work) for work in before), case + ": unmapped PCM was not silent")
                for index, work in enumerate(tail, start=9):
                    name = f"{case} restored AU {index + 1}"
                    if width == 1:
                        left, right = front[index][::2], front[index][1::2]
                        mono = [(a + b) // 2 for a, b in zip(left, right, strict=True)]
                        check_tone_tracks(work, mono, ((300, 520),), name)
                    elif width == 2:
                        check_ordered_tones(work, front[index], front[index], name, separation=100)
                    else:
                        # マスク0では位置を仮定せず、入力4音が出力全体に残ることを確認する。
                        for tone, source, slot in ((300, front, 0), (520, front, 1), (740, rear, 0), (960, rear, 1)):
                            observed = sum(tone_power(work[channel::4], tone, skip=0) for channel in range(4))
                            control = tone_power(source[index][slot::2], tone, skip=0)
                            check(100 * observed >= control, f"{name}: source tone {tone} Hz was lost")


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
        if name != "implicit_ps":  # 暗黙PSのASC再適用はcheck_csd_boundariesで境界も照合する。
            check(read_pcm(patched, name + "_same") == expected, name + ": repeated CSD changed PCM")
        for suffix in ["_normal", "_same"]:
            metadata = rows(patched, name + suffix)
            check(len(metadata) == 22 and all(tuple(row[3:7]) == formats[name] for row in metadata),
                  name + suffix + ": output format notification/PCM length")
    for name, length in [("eld_v2", 1024), ("eld_v2_sbr", 2048)]:
        expected = read_pcm(baseline, name + "_normal")
        metadata = rows(baseline, name + "_normal")
        check(any(expected) and len(metadata) == 22 and all(
            tuple(row[3:7]) == (48000, 2, 0xC, length) for row in metadata
        ), name + ": reference did not decode stereo ELDv2")
        for suffix in ("_normal", "_same"):
            case = name + suffix
            check(read_pcm(baseline, case) == read_pcm(patched, case) == expected
                  and rows(patched, case) == rows(baseline, case),
                  case + ": ELDv2 PCM or work metadata changed")
        check_eld_limit_changes(baseline, patched, name, length // 2)
    check_low_delay_csd_changes(baseline, patched)
    check_eld_v2_return(baseline, patched)
    check_drc_after_eld_change(baseline, patched)
    check_csd_limit_changes(baseline, patched)
    check_csd_boundaries(baseline, patched)
    check_pce_recovery_and_mixing(baseline, patched)
    check_continuing_implicit_he(baseline, patched)
    check_implicit_he_reconfiguration(baseline, patched)
    check_pending_pce_after_flush(baseline, patched)
    check_height_pce(baseline, patched)
    check_lower_pce(baseline, patched)
    check_implicit_lc_boundaries(baseline, patched)
    check_implicit_to_explicit_sbr(baseline, patched)
    check_restored_aac_core(baseline, patched)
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
    for channels in (3, 4):
        name = f"pce{channels}_normal"
        rear = read_pcm(baseline, f"rear{channels - 2}_normal")
        expected = []
        for frame in range(len(front) // 2):
            expected.extend(front[frame * 2:frame * 2 + 2])
            expected.extend(rear[frame * (channels - 2):(frame + 1) * (channels - 2)])
        check(read_pcm(patched, name) == expected, name + ": front/rear PCM differs from separate sources")
    pcm = read_pcm(patched, "pce4_normal")
    expected = pcm[:9 * 4096]
    for index in range(9 * 4096, len(pcm), 4):
        expected.extend(pcm[index + 2:index + 4] + pcm[index:index + 2])
    check(read_pcm(patched, "layout4") == expected, "pending work received the next PCE's channel order")
    layout_rows = rows(patched, "layout4")
    check(len(layout_rows) == 22 and all(
        tuple(row[3:7]) == (48000, 4, 0xCC if i < 9 else 0x30C, 4096)
        for i, row in enumerate(layout_rows)
    ), "PCE format/length update")
    for name in ("mono_he", "ps"):
        for suffix in ("_from_he", "_to_he"):
            case = name + suffix
            reference = rows(baseline, case)
            check(rows(patched, case) == reference, case + ": same-size HE-AAC work metadata changed")
            check(len(reference) == 22 and all(tuple(row[3:7]) == formats["he"] for row in reference),
                  case + ": CSD change did not keep 48 kHz two-channel output")
            source = "he" if suffix == "_from_he" else name
            steady = ("he" if suffix == "_to_he" else name) + "_normal"
            tail, reference_tail, following = check_transition_pcm(
                baseline, patched, case, source + "_prefix8", steady=steady
            )
            if suffix == "_to_he":
                check_work_channel_order(tail, reference_tail, following, (300, 520), case)
            elif name == "ps":
                check_ps_work_balance(tail, reference_tail, following, case, 2, read_works(baseline, steady)[9:])
            else:
                check_tail_sources(baseline, case, steady, tail, following, ((300,),) * 2)
    for direction, rates in [("up", (44100, 48000)), ("down", (48000, 44100))]:
        case = "fixed4_rate_" + direction
        observed = rows(patched, case)
        check(len(observed) == 22 and all(
            tuple(row[3:7]) == (rates[i >= 9], 4, 0x41C, 4096) for i, row in enumerate(observed)
        ), case + ": output rate/mask/PCM length")
        source = "fixed4_44100" if direction == "up" else "fixed4"
        steady = ("fixed4" if direction == "up" else "fixed4_44100") + "_normal"
        tail, reference_tail, following = check_transition_pcm(
            baseline, patched, case, source + "_normal", steady=steady
        )
        tones = (300, 520, 740, 960)
        if direction == "up":
            for index, (actual, switched, independent) in enumerate(zip(
                read_works(patched, case)[:9], read_works(baseline, case)[:9],
                read_works(baseline, "fixed4_44100_normal")[:9], strict=True
            ), start=1):
                if not is_quiet(switched) and not is_quiet(independent):
                    check_ordered_tones(actual, independent, switched, f"{case} work {index}",
                                        tones=tones, rate=rates[0])
        check_work_channel_order(tail, reference_tail, following, tones, case, rates[1],
                                 steady=read_works(baseline, steady)[9:])
    for case, prefix, channels, mask in [("fixed3_to_fixed4_limit2", "fixed3_steady2", 2, 0xC),
                                         ("fixed6_to_fixed3_limit1", "fixed6_prefix1", 1, 0x4)]:
        metadata = rows(patched, case)
        check(len(metadata) == 22 and all(tuple(row[3:7]) == (48000, channels, mask, 1024 * channels)
                                         for row in metadata), case + ": limited output format changed")
        steady = "fixed4_steady2" if channels == 2 else "fixed3_steady1"
        tones = (300, 520, 740, 960) if channels == 2 else (300, 520, 740)
        tail, reference_tail, following = check_transition_pcm(
            baseline, patched, case, prefix, steady=steady
        )
        if channels == 2:
            check_stereo_work_energy(tail, reference_tail, following, case)
        check_tail_sources(baseline, case, steady, tail, following, (tones,) * channels)
    for codec, length in [("ld", 512), ("eld", 1024)]:
        case = "fixed3_to_" + codec
        metadata = rows(patched, case)
        legacy = rows(baseline, case)
        check_transition_prefix_metadata(metadata, rows(baseline, "fixed3_steady2"), legacy, case)
        check(len(metadata) == 22 and all(
            row[:3] == expected[:3] and tuple(row[3:7]) == (48000, 1, 0x4, length)
            for row, expected in zip(metadata[9:], legacy[9:])
        ), case + ": low-delay transition output format/PCM length/PTS")
        continuation = codec + "_continuation"
        tail, _, following = check_transition_pcm(
            baseline, patched, case, "fixed3_steady2", continuation=continuation
        )
        # 同じ300 Hz入力の既知の波形は、固定版の切替と独立復号のいずれも受理する。
        for index, (actual, switched, independent) in enumerate(zip(
            pcm_works(tail, following), read_works(baseline, case)[9:], read_works(baseline, continuation), strict=True
        ), start=10):
            check(actual in (switched, independent), f"{case} work {index}: source waveform differs from both controls")
    check(read_pcm(patched, "front_reset_before_start") == read_pcm(baseline, "front_normal")
          and rows(patched, "front_reset_before_start") == rows(baseline, "front_normal"),
          "first start after reset differed from normal start")
    for name in ("ps", "implicit_ps", "mono_he"):
        for limit in (2, 6, 8):
            for termination in range(3):
                case = f"{name}_empty_limit{limit}_{termination}"
                check(read_pcm(patched, case) == read_pcm(baseline, case)
                      and rows(patched, case) == rows(baseline, case), case + ": empty work changed pending PCM")

    pce4_mix = {channels: pce4_downmix_reference(pcm, channels) for channels in (1, 2)}
    for case in ("pce4_steady2", "pce4_steady2_adts"):
        check(read_pcm(patched, case) == pce4_mix[2], case + ": stereo lost or misplaced front/rear PCM")
        captured = rows(patched, case)
        check(len(captured) == 22 and all(tuple(row[3:7]) == (48000, 2, 0xC, 2048) for row in captured),
              case + ": stereo layout changed during playback")
        check(all(any(work) for work in read_works(patched, case)[1:-2]), case + ": silent PCM before drain")
    for name, width in (("pce3", 3), ("pce4", 4), ("fixed3", 3), ("fixed4", 4)):
        for limit in (3, 4, 5, 7):
            reference = name + "_normal" if width <= limit else name + "_steady2"
            control = patched if reference == "pce4_steady2" else baseline
            geometry = formats[name] if width <= limit else (48000, 2, 0xC, 2048)
            for previous in (2, 8):
                case = f"{name}_restart{previous}-{limit}"
                check(read_pcm(patched, case) == read_pcm(control, reference),
                      case + ": PCM depends on the previous limit")
                observed = rows(patched, case)
                check(len(observed) == 22 and all(tuple(row[3:7]) == geometry for row in observed),
                      case + ": format depends on the previous limit")

    for name in ["pce3", "pce4", "ps"]:
        for old, new in [(8, 2), (2, 8), (8, 1), (1, 8)]:
            case = f"{name}_limit{old}-{new}"
            result = read_pcm(patched, case)
            native_channels = {"pce3": 3, "pce4": 4, "ps": 2}[name]
            channels = min(native_channels, new)
            mask = {1: 0x4, 2: 0xC, 3: 0x40C, 4: 0xCC}[channels]
            samples = (2048 if name == "ps" else 1024) * channels
            metadata = rows(patched, case)
            following = metadata[9:]
            # PSの既存不具合は、固定版で実際に長さが異なるworkだけ許容する。
            legacy = rows(baseline, case) if name == "ps" and 1 in (old, new) else None
            check(len(following) == 13 and all(
                tuple(row[3:6]) == (48000, channels, mask)
                and (row[6] == samples or (legacy is not None and row[6] == legacy[i][6]))
                for i, row in enumerate(following, start=9)
            ), name + ": new output width/mask/PCM length differs from limit")
            if name == "ps" and old != 1 and new != 1:
                check(result == read_pcm(patched, "ps_normal"), "unchanged PS output width interrupted PCM")
                check(metadata == rows(patched, "ps_normal"), case + ": PCM moved between work timestamps")
            else:
                if name == "ps":
                    continuation = "ps_empty_limit2_2" if new == 1 else "ps_normal"
                    prefix = f"ps_prefix{old}"
                    tail, reference_tail, following = check_transition_pcm(
                        baseline, patched, case, prefix, continuation=continuation
                    )
                    fixed_switch = list(pcm_works(read_pcm(baseline, case), legacy))[9:]
                    check_ps_work_balance(tail, reference_tail, following, case, channels,
                                          read_works(baseline, continuation)[9:], fixed_switch)
                    check_transition_prefix_metadata(metadata, rows(baseline, prefix), legacy, case)
                else:
                    prefix_name = f"{name}_prefix{old}"
                    prefix = read_pcm(patched, prefix_name)
                    expected_rows = rows(patched, prefix_name)
                    old_format = formats[name] if old == 8 else (48000, old, {1: 0x4, 2: 0xC}[old], 1024 * old)
                    old_reference = (pce4_mix[old] if name == "pce4" and old < 8 else
                                     read_pcm(baseline, name + ("_normal" if old == 8 else f"_steady{old}")))
                    check([tuple(row[3:7]) for row in expected_rows] == [old_format] * 9,
                          prefix_name + ": old work format differs from configured output")
                    check(prefix == old_reference[:9 * old_format[3]],
                          prefix_name + ": old PCM differs from independent decode")
                    check(result[:len(prefix)] == prefix, case + ": old output changed at channel-limit boundary")
                    check(metadata[:9] == expected_rows, case + ": old work size/PTS/format changed")
                    actual_works = read_works(patched, case)
                    if name == "pce4" and new < 8:
                        # 2/2の固定版は中間workが無音になるため、独立した前後音源の縮退結果と照合する。
                        for i, actual in enumerate(actual_works[9:], start=10):
                            work = f"{case} work {i}"
                            reference = pce4_mix[new][(i - 1) * samples:i * samples]
                            tracks = ((300, 740), (520, 960)) if channels == 2 else ((300, 520, 740, 960),)
                            check_source_tones(actual, reference, reference, tracks, work)
                            if channels == 2:
                                for tones in ((300, 520), (740, 960)):
                                    check_ordered_tones(actual, reference, reference, work, tones=tones)
                        continue
                    fixed_works = read_works(baseline, case)
                    steady = name + (f"_steady{new}" if new < 8 else "_normal")
                    audio_tones = (300, 520, 740, 960)[:native_channels]
                    tracks = (audio_tones,) * channels
                    fixed_rows = rows(baseline, case)[9:]
                    for i, (actual, switched, expected, fixed_row) in enumerate(zip(
                        actual_works[9:], fixed_works[9:],
                        read_works(baseline, steady)[9:], fixed_rows, strict=True
                    ), start=10):
                        work = f"{case} work {i}"
                        if new == 8 and any(actual):
                            # 独立復号が位置を示す。基準版が空でも、実際に返したネイティブPCMを検査する。
                            check_ordered_tones(actual, expected, expected, work, tones=audio_tones, separation=100,
                                                require_level=any(switched))
                        if fixed_row[4] == channels and any(switched):
                            if channels == 2:
                                check_stereo_energy(actual, switched, work, independent=expected)
                            else:
                                check(100 * pcm_energy(actual) >= min(pcm_energy(switched), pcm_energy(expected)),
                                      work + ": PCM lost its audio")
                            if new < 8:
                                check_source_tones(actual, switched, expected, tracks, work)
                                if channels == 2:
                                    check_ordered_tones(actual, expected, switched, work)
    pce4_rows = rows(patched, "pce4_normal")
    for name in ["pce4_empty_eos", "pce4_drain"]:
        check(read_pcm(patched, name) == pcm, name + ": incomplete PCM")
        metadata = rows(patched, name)
        check(metadata[:22] == pce4_rows, name + ": audio work length/format/PTS changed")
        if name == "pce4_empty_eos":
            check(len(metadata) == 23 and tuple(metadata[-1][3:7]) == (48000, 4, 0xCC, 0),
                  name + ": expected one final empty EOS work")
        else:
            check(len(metadata) == 22, name + ": unexpected extra work after drain")
    check(read_pcm(patched, "ps_flush") == read_pcm(baseline, "ps_flush"), "flush continuation regressed")
    check(all(tuple(row[3:7]) == formats["ps"] for row in rows(patched, "ps_flush")),
          "resume lost the queried PS output format")
    recovery = rows(patched, "ps_flush_fault")
    check(len(recovery) == 13 and recovery == rows(baseline, "ps_flush_fault"),
          "recovered PS work size/PTS/format differs from LineageOS")
    fault = read_pcm(patched, "ps_flush_fault")
    reference_fault = read_pcm(baseline, "ps_flush_fault")
    reference_clean = read_pcm(baseline, "ps_flush")
    check(len(fault) == len(reference_fault) == len(reference_clean) and all(
        abs(observed - clean) <= abs(old - clean)
        for observed, old, clean in zip(fault, reference_fault, reference_clean)
    ), "a single flush decode error worsened PCM relative to the fixed reference")
    check_pcm_work_energy(fault, reference_fault, recovery, "ps_flush_fault")
    for codec in ("lc", "ps"):
        reference = f"{codec}_pool_0"
        expected = read_pcm(baseline, reference)
        for failures in (0, 1, 2):
            name = f"{codec}_pool_{failures}"
            check(read_pcm(baseline, name) == read_pcm(patched, name) == expected and any(expected),
                  name + ": flush after allocation failure changed PCM")
            check(rows(baseline, name) == rows(patched, name) == rows(baseline, reference),
                  name + ": flush after allocation failure changed work metadata")
            fixed_stats = [int(value) for value in (baseline / (name + ".flush")).read_text().split()]
            actual_stats = [int(value) for value in (patched / (name + ".flush")).read_text().split()]
            check(len(fixed_stats) == len(actual_stats) == (2 if failures < 2 else 1)
                  and actual_stats[-1] == fixed_stats[-1], name + ": flush after allocation failure changed FDK drain count")
            if failures < 2:
                check(fixed_stats[0] > 0 and 100 * actual_stats[0] >= fixed_stats[0],
                      name + ": PCM lost its audio before flush")
    layout_after_flush = rows(patched, "layout4_flush")
    check(len(layout_after_flush) == 12 and
          all(tuple(row[3:7]) == (48000, 4, 0x30C, 4096) for row in layout_after_flush),
          "resume lost the four-channel layout whose notifying work was flushed")
    front_flush = read_pcm(baseline, "front_flush")
    rear_flush = read_pcm(baseline, "rear2_flush")
    expected = []
    for i in range(0, len(front_flush), 2):
        expected.extend(rear_flush[i:i + 2] + front_flush[i:i + 2])
    check(read_pcm(patched, "layout4_flush") == expected, "resume PCM differs from independent front/rear sources")
    for path in patched.glob("*.csv"):
        for row in rows(patched, path.stem):
            check(row[7] == 1 and row[1] == row[2], path.stem + ": uncompleted work or wrong PTS")
    print(f"AAC host checks: {len(list(baseline.glob('*.csv')))} baseline comparisons and "
          f"{len(list(patched.glob('*.csv')))} patched scenarios passed; "
          "independent dual SCE, PCE and fixed 3/4ch PCM/masks, pending PCE order, LC/HE/HEv2/ELDv2, repeated CSD, "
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
        transition = destination / "AacOutputTransition.cpp"
        extra = []
        if transition.exists():
            # 同じFDKアーカイブを使用し、製品と同じ関数境界をラップする。
            extra = ["-I", str(fdk / "libAACdec/src"), str(transition),
                     "-Wl,--wrap=pcmDmx_ApplyFrame",
                     "-Wl,--wrap=_Z16pcmLimiter_ApplyP9TDLimiterPiPsS1_ij",
                     "-Wl,--wrap=_Z26applyDrcLevelNormalizationP8CDrcInfoPiS1_S1_ijjjjj"]
            run([compiler, "-std=c++17", "-O2", *includes,
                 "-I", str(destination), "-I", str(fdk / "libPCMutils/src"), "-fsyntax-only",
                 str(adapter / "mixguard.cpp")])
        run([compiler, "-std=c++17", "-O2", "-I", str(adapter), "-I", str(destination), *includes,
             str(adapter / "test.cpp"), str(destination / "DrcPresModeWrap.cpp"),
             *extra, str(library), "-o", str(executable)])
        result = destination / "results"
        command = [str(executable), str(result)]
        if name == "baseline":
            command.append("--baseline")
        run(command)
        results.append(result)
    validate(*results)


if __name__ == "__main__":
    main()
