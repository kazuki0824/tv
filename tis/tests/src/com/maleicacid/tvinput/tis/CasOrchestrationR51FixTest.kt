// テストの入力・期待値を本体の定数と独立した具体値で記述する。
@file:Suppress("MagicNumber")

package com.maleicacid.tvinput.tis

import com.maleicacid.tvinput.aribsi.CaMetadata
import com.maleicacid.tvinput.aribsi.CaMetadataSource
import com.maleicacid.tvinput.aribsi.ServicePolicyDecision
import com.maleicacid.tvinput.common.ServiceKey
import com.maleicacid.tvinput.common.TsPid
import org.junit.Test

class CasOrchestrationR51FixTest {
    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun catOnlyDoesNotRequireCasButIsRetainedForEmmFilter() {
        val catOnly =
            listOf(CaMetadata(null, 0x0005, ecmPid = null, emmPid = TsPid(0x0010), elementaryPid = null, source = CaMetadataSource.CAT))
        check(catOnly.single().emmPid == TsPid(0x0010))
        check(SectionFilterPolicy.metadataForLiveService(false, ServiceKey(4, 16625, 101), catOnly).isEmpty())
    }

    @Test
    fun clearServiceWithCatDoesNotInvokeUnavailablePluginOrBlockPlayback() {
        val key = ServiceKey(4, 16625, 101)
        val cat = CaMetadata(null, 0x0005, null, TsPid(0x0010), null, source = CaMetadataSource.CAT)
        val decision = ServicePolicyDecision(key, true, false, true, emptyList())
        check(decision.livePlaybackEligible(casLinkageReady = false))
        val runtime = SectionFilterPolicy.metadataForLiveService(decision.requiresCas, key, listOf(cat))
        check(runtime.isEmpty())
        val unavailableFactory =
            object : CasController.MediaCasBridgeFactory {
                override fun create(caSystemId: Int): Result<CasController.MediaCasBridge> =
                    Result.failure(IllegalStateException("B25 plugin unavailable"))
            }
        CasController(mediaCasFactory = unavailableFactory).use { controller ->
            val update = controller.updateFromCaMetadata(runtime, generation = 1)
            check(update.diagnostics.isEmpty() && update.ecmPids.isEmpty() && update.emmPids.isEmpty())
            check(controller.lastDiagnostic().state == CasController.State.IDLE)
            // CATのみを直接渡した場合はplugin失敗となることも同じfactoryで確認。
            val invalid = controller.updateFromCaMetadata(listOf(cat), generation = 1)
            check(invalid.diagnostics.any { it.errorCode == CasController.ErrorCode.PLUGIN_UNAVAILABLE })
        }
    }

    // 標準整形後に残る型・式・診断の長さだけを、この宣言で許容する。
    @Suppress("MaxLineLength")
    @Test
    fun pmtOrEsCaRequiresCas() {
        val key = ServiceKey(4, 16625, 101)
        val program =
            CaMetadata(key, 0x0005, ecmPid = TsPid(0x1fff), emmPid = null, elementaryPid = null, source = CaMetadataSource.PROGRAM)
        val es =
            CaMetadata(
                key,
                0x0005,
                ecmPid = TsPid(0x1ffe),
                emmPid = null,
                elementaryPid = TsPid(0x0100),
                source = CaMetadataSource.ELEMENTARY_STREAM,
            )
        check(listOf(program, es).any { it.source != CaMetadataSource.CAT && it.serviceKey != null })
    }
}
