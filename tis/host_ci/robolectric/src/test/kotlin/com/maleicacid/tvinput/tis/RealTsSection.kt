// テストの入力・期待値と試験専用の入出力形式を具体値で照合する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import android.media.tv.tuner.filter.Filter
import android.media.tv.tuner.filter.SectionEvent
import android.media.tv.tuner.filter.SectionSettingsWithSectionBits
import android.media.tv.tuner.filter.TsFilterConfiguration
import com.maleicacid.tvinput.common.TsPid
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.robolectric.shadow.api.Shadow
import org.robolectric.util.ReflectionHelpers
import java.io.DataInputStream
import java.io.File
import java.nio.file.Files
import java.security.MessageDigest
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

internal data class RealTsSection(
    val pid: Int,
    val bytes: ByteArray,
    val packet: Int,
)

internal fun deliverIfOpen(
    tuner: TunerController,
    owner: ControllerSerialExecutor,
    sdk: TunerFrontendLeaseTransitionTest.NativeTuner,
    section: RealTsSection,
) {
    val filter =
        owner
            .submitControl {
                filters(tuner)[TsPid(section.pid)].orEmpty().singleOrNull {
                    val config = Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(it).configuration
                    val settings = (config as TsFilterConfiguration).settings as SectionSettingsWithSectionBits
                    settings.mask.isEmpty() || settings.filterBytes.single() == section.bytes.first()
                }
            }.get(5, TimeUnit.SECONDS)
    if (filter != null) {
        deliver(sdk, filter, section)
        awaitIdle(owner)
    }
}

// 既存ownerの読み取り専用観測。長い型名を一式で示す。
@Suppress("MaxLineLength")
internal fun filters(tuner: TunerController): Map<TsPid, List<Filter>> = ReflectionHelpers.getField(tuner, "sectionFilters")

internal fun deliver(
    sdk: TunerFrontendLeaseTransitionTest.NativeTuner,
    filter: Filter,
    section: RealTsSection,
) {
    Shadow.extract<TunerFrontendLeaseTransitionTest.NativeFilter>(filter).offer(section.bytes)
    sdk.filterCallbacks.getValue(filter).onFilterEvent(filter, arrayOf(sectionEvent(section)))
}

internal fun sectionEvent(section: RealTsSection): SectionEvent =
    ReflectionHelpers.callConstructor(
        SectionEvent::class.java,
        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, section.bytes[0].toInt() and 255),
        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
        ReflectionHelpers.ClassParameter.from(Int::class.javaPrimitiveType, 0),
        ReflectionHelpers.ClassParameter.from(Long::class.javaPrimitiveType, section.bytes.size.toLong()),
    )

internal fun awaitIdle(owner: ControllerSerialExecutor) {
    val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
    val reached = CountDownLatch(1)
    // dataと同じ優先度の末尾へ入れ、dequeueと実行開始の間も完了と誤認しない。
    while (true) {
        try {
            owner.executeData { reached.countDown() }
            break
        } catch (_: DataCapacityExceededException) {
            check(System.nanoTime() < deadline) { "controllerのdata受付が回復しません" }
            Thread.sleep(1)
        }
    }
    check(reached.await((deadline - System.nanoTime()).coerceAtLeast(0), TimeUnit.NANOSECONDS)) {
        "controllerのdata処理が完了しません"
    }
    // marker自身のpermit返却も完了させてから、次の容量試験へ進む。
    owner.submitControl { }.get(5, TimeUnit.SECONDS)
}

internal fun runHal(
    input: File,
    expected: JSONObject,
    references: List<JSONObject>,
    hevcOutput: File? = null,
): List<RealTsSection> {
    val diagnostics = File(checkNotNull(System.getProperty("realTs.diagnosticsDirectory")))
    Files.createDirectories(diagnostics.toPath())
    val directory = Files.createTempDirectory(diagnostics.toPath(), "real-ts-").toFile()
    val output = File(directory, "sections.bin")
    val log = File(directory, "hal.log")
    val executable = File(checkNotNull(System.getProperty("realTs.executable")))
    check(executable.canExecute()) { "HAL試験実行器がありません: $executable" }
    val command =
        listOf(executable.absolutePath, input.absolutePath, output.absolutePath) +
            references.map { "${it.getInt("pid")}:${it.getInt("table_id")}" } +
            listOfNotNull(hevcOutput?.let { "--hevc-output=${it.absolutePath}" })
    val process = ProcessBuilder(command).redirectErrorStream(true).redirectOutput(log).start()
    val cleanup =
        AutoCloseable {
            if (process.isAlive) {
                process.destroyForcibly()
                check(process.waitFor(5, TimeUnit.SECONDS)) { "HAL試験プロセスを回収できません: $log" }
            }
        }
    cleanup.use {
        check(process.waitFor(30, TimeUnit.SECONDS)) { "HAL試験が時間切れです: $log" }
        assertEquals(log.readText(), 0, process.exitValue())
    }
    check(output.length() in 20..1048576) { "HAL出力の長さが不正です" }
    return readSections(output, expected, references.sumOf { it.getInt("section_count") }, references.size)
}

private fun readSections(
    file: File,
    expected: JSONObject,
    count: Int,
    filters: Int,
): List<RealTsSection> =
    DataInputStream(file.inputStream().buffered()).use { stream ->
        val sections =
            (0 until count).map { sequence ->
                assertEquals("配送順序", sequence, stream.readInt())
                val packet = stream.readInt()
                check(packet in 1..expected.getInt("complete_packets"))
                val pid = stream.readInt()
                checkNotNull(TsPid.fromOrNull(pid))
                val length = stream.readInt()
                check(length.toLong() in 3..SectionFilterPolicy.MAX_SECTION_EVENT_BYTES)
                val bytes = ByteArray(length)
                stream.readFully(bytes)
                RealTsSection(pid, bytes, packet)
            }
        assertEquals("終了報告", -1, stream.readInt())
        assertEquals(expected.getInt("complete_packets"), stream.readInt())
        assertEquals(expected.getInt("trailing_bytes"), stream.readInt())
        assertEquals(count, stream.readInt())
        assertEquals("照合・解放したキュー数", filters, stream.readInt())
        assertEquals("終了報告後の余分なデータ", -1, stream.read())
        sections
    }

internal fun verifySections(
    sections: List<RealTsSection>,
    references: List<JSONObject>,
) {
    val groups = sections.groupBy { it.pid to (it.bytes.first().toInt() and 255) }
    assertEquals(references.map { it.getInt("pid") to it.getInt("table_id") }.toSet(), groups.keys)
    references.forEach { reference ->
        val key = reference.getInt("pid") to reference.getInt("table_id")
        val group = groups.getValue(key)
        assertEquals("$key セクション数", reference.getInt("section_count"), group.size)
        assertEquals("$key バイト数", reference.getInt("payload_bytes"), group.sumOf { it.bytes.size })
        val hashes =
            objects(reference.getJSONArray("unique_sections")).associate {
                it.getString("sha256") to it.getInt("count")
            }
        assertEquals("$key セクション内容", hashes, group.groupingBy { sha256(it.bytes) }.eachCount())
    }
}

internal fun objects(array: JSONArray): List<JSONObject> = (0 until array.length()).map(array::getJSONObject)

internal fun sha256(bytes: ByteArray): String =
    MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it.toInt() and 255) }

internal fun realTsSections(): Pair<JSONObject, List<RealTsSection>> {
    val directory = File(checkNotNull(System.getProperty("realTs.fixtureDirectory")))
    val expected = JSONObject(File(directory, "expected.json").readText())
    val input = File(directory, expected.getString("fixture"))
    assertEquals(expected.getLong("size_bytes"), input.length())
    assertEquals(expected.getString("sha256"), sha256(input.readBytes()))
    val references = objects(expected.getJSONArray("section_reference"))
    val sections = runHal(input, expected, references)
    verifySections(sections, references)
    return expected to sections
}
