package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.content.Intent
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
    private var epgTargets: DailyEpgSchedule.TargetSelection? = null
    private var displayedScan: ScanState.Running? = null
        set(value) {
            if (field?.generation != value?.generation || field?.purpose != value?.purpose) {
                // 旧表示で押したキーと、タッチを離してから配送されるクリックを次の走査に渡さない。
                cancelButton.cancelPendingInputEvents()
                cancelButton.isPressed = false
            }
            field = value
            cancelButton.isEnabled = value != null
        }

    private var inputId: String? = null
    private var inputAvailable = false
    private var setupGeneration: Int? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        restoreSetupRequest(savedInstanceState)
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
                text = START_SCAN
                isEnabled = inputAvailable
                setOnClickListener {
                    if (!isEnabled) return@setOnClickListener
                    val retry = !inputAvailable
                    val id = verifiedInputId() ?: return@setOnClickListener
                    if (retry) return@setOnClickListener
                    val accepted = ChannelScanManager.startIfIdle(this@SetupActivity, id, ::onScanStartRejected)
                    if (accepted != null) setupGeneration = accepted
                }
            }
        cancelButton =
            Button(this).apply {
                text = "スキャン中止"
                isEnabled = false
                setOnClickListener {
                    val running = displayedScan
                    if (isEnabled && running != null && verifiedInputId() != null) {
                        ChannelScanManager.cancelIfCurrent(running.generation, running.purpose)
                    }
                }
            }
        layout.addView(statusView)
        layout.addView(progressBar)
        layout.addView(scanButton)
        layout.addView(cancelButton)
        setContentView(layout.inSafeScrollArea())
        if (inputId == null) {
            statusView.setText(R.string.invalid_setup_request)
            progressBar.visibility = View.GONE
            setResult(RESULT_CANCELED)
        } else {
            epgTargets = DailyEpgSchedule.addSettings(this, layout, ::verifiedInputId)
            setInputAvailable(inputAvailable)
            if (inputAvailable) statusView.showPendingBootSync()
        }
    }

    private fun restoreSetupRequest(saved: Bundle?) {
        val requested = intent.resolveInputId()
        val sameRequest = requested != null && requested == saved?.getString(STATE_INPUT_ID)
        inputAvailable = scanStartAllowed(requested, TisInputIdResolver.isOwnInputId(this, requested))
        // 保存したIDは再確認の対象に限る。現在の入力一覧との照合を省略しない。
        inputId = requested?.takeIf { sameRequest || inputAvailable }
        if (sameRequest) setupGeneration = saved?.getInt(STATE_SETUP_GENERATION)?.takeIf { it > 0 }
    }

    override fun onResume() {
        super.onResume()
        verifiedInputId()
    }

    // 起動時に照合できたIDだけを再確認する。復帰時は現在の状態を購読し直すだけで走査を始めない。
    private fun verifiedInputId(): String? {
        val id = inputId ?: return null
        val available = TisInputIdResolver.isOwnInputId(this, id)
        if (available != inputAvailable) setInputAvailable(available)
        return id.takeIf { available }
    }

    private fun setInputAvailable(available: Boolean) {
        inputAvailable = available
        scanButton.cancelPendingInputEvents()
        scanButton.isPressed = false
        epgTargets?.setAvailable(available)
        if (available) {
            scanButton.text = START_SCAN
            ChannelScanManager.addListener(this)
        } else {
            ChannelScanManager.removeListener(this)
            displayedScan = null
            progressBar.visibility = View.GONE
            statusView.text = "テレビ入力を確認できません。入力が戻ったら再確認してください。"
            scanButton.text = "テレビ入力を再確認"
            scanButton.isEnabled = true
            setResult(RESULT_CANCELED)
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
        inputId?.let { outState.putString(STATE_INPUT_ID, it) }
        setupGeneration?.let { outState.putInt(STATE_SETUP_GENERATION, it) }
        super.onSaveInstanceState(outState)
    }

    override fun onScanStateChanged(state: ScanState) {
        runOnUiThread {
            if (isFinishing || isDestroyed || !inputAvailable) return@runOnUiThread
            val generation = setupGeneration
            // 進捗だけを最新の通知に限定する。自画面の成功は次の同期が始まっても受け取る。
            val published = shouldFinishSetupForState(state, generation, invalidInputId = !inputAvailable)
            if (published || (generation != null && generation == ChannelScanManager.lastPublishedSetupGeneration)) {
                if (verifiedInputId() != null) {
                    setResult(RESULT_OK)
                    finish()
                }
                return@runOnUiThread
            }
            if (ChannelScanManager.currentState() === state) renderScanState(state)
        }
    }

    private fun renderScanState(state: ScanState) {
        val running = state as? ScanState.Running
        val progress = running?.progress
        val blocked = ChannelScanManager.isTunerReleaseBlocked()
        scanButton.isEnabled = inputAvailable && running == null && !blocked
        displayedScan = running?.takeIf { progress == null || progress.candidate != null }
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

    companion object {
        private const val START_SCAN = "チャンネルスキャン開始"
        private const val CONTENT_PADDING_DP = 24
        private const val STATUS_TEXT_SIZE_SP = 18f
        private const val STATE_INPUT_ID = "maleicacid.verifiedSetupInput"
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
        epgTargets?.setAvailable(false)
        ChannelScanManager.removeListener(this)
        super.onDestroy()
    }
}

private fun TextView.showPendingBootSync() {
    if (DirectBootGuard.pendingState(context.applicationContext).pending) {
        text = context.getString(R.string.boot_epg_sync_pending_status, text, "SetupActivity.onCreate")
    }
}

private fun Intent?.resolveInputId(): String? {
    val extras = this?.extras
    return extras?.getString("android.media.tv.extra.INPUT_ID")
        ?: extras?.getString("android.media.tv.extra.input_id")
        ?: this?.getStringExtra("inputId")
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

private fun setupScanText(progress: SetupScanProgress?): String {
    if (progress == null) return "チャンネルスキャンを準備中です。"
    val status =
        when {
            progress.candidate != null -> "${progress.candidate.physicalChannelLabel()}をスキャン中です。"
            progress.rollingBack -> "スキャンに失敗したため、新規登録を取り消しています。"
            else -> "スキャン結果を反映中です。"
        }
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
