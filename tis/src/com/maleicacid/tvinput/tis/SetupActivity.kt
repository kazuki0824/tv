package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.os.Bundle
import android.view.View
import android.view.WindowInsets
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import com.maleicacid.tvinput.R
import kotlin.math.roundToInt

class SetupActivity :
    Activity(),
    ChannelScanManager.Listener {
    private lateinit var statusView: TextView
    private lateinit var progressBar: ProgressBar
    private lateinit var scanButton: Button
    private lateinit var cancelButton: Button
    private var inputId: String? = null
    private var invalidInputId: Boolean = false
    private var setupGeneration: Int? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        inputId = resolveInputId()
        invalidInputId = !scanStartAllowed(inputId, TisInputIdResolver.isOwnInputId(this, inputId))
        setupGeneration = savedInstanceState?.getInt(STATE_SETUP_GENERATION)?.takeIf { it > 0 }
        val layout =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                val padding = (CONTENT_PADDING_DP * resources.displayMetrics.density).roundToInt()
                setPadding(padding, padding, padding, padding)
            }
        statusView = TextView(this).apply { textSize = STATUS_TEXT_SIZE_SP }
        progressBar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal)
        scanButton =
            Button(this).apply {
                text = "チャンネルスキャン開始"
                isEnabled = !invalidInputId
                setOnClickListener {
                    val resolved = inputId
                    if (!scanStartAllowed(resolved, TisInputIdResolver.isOwnInputId(this@SetupActivity, resolved))) {
                        invalidInputId = true
                        scanButton.isEnabled = false
                        ChannelScanManager.removeListener(this@SetupActivity)
                        statusView.setText(R.string.invalid_setup_request)
                        setResult(RESULT_CANCELED)
                    } else {
                        val accepted =
                            ChannelScanManager.startIfIdle(
                                this@SetupActivity,
                                requireNotNull(resolved),
                                this@SetupActivity::onScanStartRejected,
                            )
                        if (accepted != null) setupGeneration = accepted
                    }
                }
            }
        cancelButton =
            Button(this).apply {
                text = "スキャン中止"
                isEnabled = false
            }
        layout.addView(statusView)
        layout.addView(progressBar)
        layout.addView(scanButton)
        layout.addView(cancelButton)
        if (!invalidInputId) DailyEpgSchedule.addSettings(this, layout, requireNotNull(inputId))
        setContentView(layout.inSafeScrollArea())
        if (invalidInputId) {
            statusView.setText(R.string.invalid_setup_request)
            progressBar.visibility = View.GONE
            setResult(RESULT_CANCELED)
        } else {
            ChannelScanManager.addListener(this)
            drainDirectBootPending("SetupActivity.onCreate")
        }
    }

    private fun onScanStartRejected(failure: ScanState.Failed?) {
        if (ChannelScanManager.isTunerReleaseBlocked()) {
            renderScanState(ChannelScanManager.currentState())
            return
        }
        statusView.text =
            if (failure != null) {
                scanStatusText(failure)
            } else {
                "前のスキャンを終了中です。少し待ってから再度開始してください。"
            }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        setupGeneration?.let { outState.putInt(STATE_SETUP_GENERATION, it) }
        super.onSaveInstanceState(outState)
    }

    private fun resolveInputId(): String? {
        val extras = intent?.extras
        return extras?.getString("android.media.tv.extra.INPUT_ID")
            ?: extras?.getString("android.media.tv.extra.input_id")
            ?: intent?.getStringExtra("inputId")
    }

    override fun onScanStateChanged(state: ScanState) {
        runOnUiThread {
            if (isFinishing || isDestroyed) return@runOnUiThread
            if (invalidInputId || ChannelScanManager.currentState() !== state) return@runOnUiThread
            renderScanState(state)
            when (state) {
                is ScanState.Completed -> {
                    if (shouldFinishSetupForState(state, setupGeneration, invalidInputId)) {
                        setResult(RESULT_OK)
                        finish()
                    }
                }

                is ScanState.Failed -> {
                    if (state.purpose == ScanPurpose.SETUP_SCAN && state.generation == setupGeneration) {
                        setResult(RESULT_CANCELED)
                    }
                }

                is ScanState.Cancelled -> {
                    if (state.purpose == ScanPurpose.SETUP_SCAN && state.generation == setupGeneration) {
                        setResult(RESULT_CANCELED)
                    }
                }

                is ScanState.Idle,
                is ScanState.Running,
                -> {
                    // 完了前の状態では通知しない。
                }
            }
        }
    }

    private fun renderScanState(state: ScanState) {
        val running = state as? ScanState.Running
        val progress = running?.progress
        val blocked = ChannelScanManager.isTunerReleaseBlocked()
        scanButton.isEnabled = !invalidInputId && running == null && !blocked
        cancelButton.isEnabled = running != null && (progress == null || progress.candidate != null)
        cancelButton.setOnClickListener {
            if (cancelButton.isEnabled && running != null) {
                ChannelScanManager.cancelIfCurrent(running.generation, running.purpose)
            }
        }
        progressBar.visibility = if (progress == null) View.GONE else View.VISIBLE
        if (progress != null) {
            progressBar.max = progress.total
            progressBar.progress = progress.completed
        }
        statusView.text =
            if (blocked) {
                "$RELEASE_WARNING\n前回の結果　${scanStatusText(state)}"
            } else {
                scanStatusText(state)
            }
    }

    private fun scanStatusText(state: ScanState): String =
        when (state) {
            is ScanState.Idle -> {
                "チャンネルスキャンを開始できます。"
            }

            is ScanState.Running -> {
                when (state.purpose) {
                    ScanPurpose.SETUP_SCAN -> setupScanText(state.progress)
                    ScanPurpose.BOOT_EPG_SYNC -> "起動後EPG同期を実行中です。"
                    ScanPurpose.PERIODIC_EPG_REFRESH -> "番組表を更新中です。"
                    ScanPurpose.BACKGROUND_MAINTENANCE -> "バックグラウンドチャンネル保守を実行中です。"
                }
            }

            is ScanState.Completed -> {
                val diagnostics =
                    state.result.diagnostics.joinToString("\n") {
                        "${it.candidate.displayChannel}: ${it.message}"
                    }
                val unit = if (state.purpose == ScanPurpose.SETUP_SCAN) "選局候補数（BSはTSごと）" else "スキャン数"
                "${purposeLabel(state.purpose)} 完了\n" +
                    "$unit=${state.result.scanned} 公開数=${state.result.published}" +
                    if (diagnostics.isNotBlank()) "\n$diagnostics" else ""
            }

            is ScanState.Failed -> {
                "${purposeLabel(state.purpose)} 失敗: ${state.message}"
            }

            is ScanState.Cancelled -> {
                "${purposeLabel(state.purpose)} 中止"
            }
        }

    private fun purposeLabel(purpose: ScanPurpose): String =
        when (purpose) {
            ScanPurpose.SETUP_SCAN -> "設定スキャン"
            ScanPurpose.BOOT_EPG_SYNC -> "起動後EPG同期"
            ScanPurpose.PERIODIC_EPG_REFRESH -> "番組表更新"
            ScanPurpose.BACKGROUND_MAINTENANCE -> "バックグラウンドチャンネル保守"
        }

    private fun drainDirectBootPending(source: String) {
        val state = DirectBootGuard.pendingState(applicationContext)
        if (state.pending) {
            statusView.text = getString(R.string.boot_epg_sync_pending_status, statusView.text, source)
        }
    }

    companion object {
        private const val CONTENT_PADDING_DP = 24
        private const val STATUS_TEXT_SIZE_SP = 18f
        private const val STATE_SETUP_GENERATION = "maleicacid.setupGeneration"

        internal fun scanStartAllowed(
            candidateInputId: String?,
            isOwnInputId: Boolean,
        ): Boolean = !candidateInputId.isNullOrBlank() && isOwnInputId

        internal fun shouldFinishSetupForState(
            state: ScanState,
            activeSetupGeneration: Int?,
            invalidInputId: Boolean,
        ): Boolean = !invalidInputId && state is ScanState.Completed && state.publishedSetupFor(activeSetupGeneration)
    }

    override fun onDestroy() {
        ChannelScanManager.removeListener(this)
        super.onDestroy()
    }
}

private fun setupScanText(progress: SetupScanProgress?): String {
    if (progress == null) return "チャンネルスキャンを準備中です。"
    val status = progress.candidate?.let { "${it.physicalChannelLabel()}をスキャン中です。" } ?: "スキャン結果を反映中です。"
    return "$status\n物理チャンネル ${progress.completed} / ${progress.total} 完了"
}

private fun ScanCandidate.physicalChannelLabel(): String =
    when (kind) {
        ScanCandidateKind.ISDB_T_UHF -> "地上波 UHF ${displayChannel}ch"
        ScanCandidateKind.ISDB_T_CATV -> "CATV ${displayChannel}ch"
        ScanCandidateKind.ISDB_S_BS -> displayChannel
        ScanCandidateKind.ISDB_S_110CS -> "110度CS $displayChannel"
    }

private const val RELEASE_WARNING = "チューナーの解放に失敗したため、スキャンを開始できません。端末を再起動してください。"

// 公開後は設定画面が既に終了していることがある。画面の参照を保持せず結果とは別に知らせる。
internal fun showSetupReleaseWarning(context: Context) {
    context.mainExecutor.execute {
        Toast.makeText(context, RELEASE_WARNING, Toast.LENGTH_LONG).show()
    }
}

// ScrollViewの高さ自体を安全領域に合わせ、方向キー移動でフォーカス先を隠さない。
private fun View.inSafeScrollArea(): FrameLayout {
    val root = FrameLayout(context)
    root.setOnApplyWindowInsetsListener { view, insets ->
        val safe = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
        view.setPadding(safe.left, safe.top, safe.right, safe.bottom)
        insets
    }
    val scroll = ScrollView(context)
    scroll.addView(this)
    root.addView(scroll)
    return root
}
