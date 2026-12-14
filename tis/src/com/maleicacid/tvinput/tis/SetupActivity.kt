package com.maleicacid.tvinput.tis

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Rect
import android.os.Binder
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
import java.util.concurrent.Executors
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

    private lateinit var layout: LinearLayout
    private val inputWorker = Executors.newSingleThreadExecutor()
    private var checks: SetupInputChecks? = null
    private var inputId: String? = null
    private var inputAvailable = false
    private var setupRequest: SetupScanRequest? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val requested = intent.resolveInputId()
        if (requested != null && requested == savedInstanceState?.getString(STATE_INPUT_ID)) {
            inputId = requested
            setupRequest = (savedInstanceState.getBinder(STATE_SETUP_REQUEST) as? SavedRequest)?.request
        }
        layout = LinearLayout(this)
        layout.orientation = LinearLayout.VERTICAL
        val padding = (CONTENT_PADDING_DP * resources.displayMetrics.density).roundToInt()
        layout.setPadding(padding, padding, padding, padding)
        statusView = TextView(this)
        statusView.textSize = STATUS_TEXT_SIZE_SP
        progressBar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal)
        scanButton =
            Button(this).apply {
                text = START_SCAN
                isEnabled = false
                onEnabledClick {
                    val retry = !inputAvailable
                    val state = ChannelScanManager.currentState()
                    checks?.scanAction(state) { id ->
                        if (!retry && isEnabled && state === ChannelScanManager.currentState()) {
                            val accepted = ChannelScanManager.startIfIdle(this@SetupActivity, id, ::onScanStartRejected)
                            if (accepted != null) setupRequest = accepted
                        }
                    }
                }
            }
        cancelButton =
            Button(this).apply {
                text = "スキャン中止"
                isEnabled = false
                onEnabledClick {
                    val running = displayedScan ?: return@onEnabledClick
                    checks?.scanAction(running) {
                        if (isEnabled) ChannelScanManager.cancelIfCurrent(running.generation, running.purpose)
                    }
                }
            }
        layout.addView(statusView)
        layout.addView(progressBar)
        layout.addView(scanButton)
        layout.addView(cancelButton)
        setContentView(layout.inSafeScrollArea())
        progressBar.visibility = View.GONE
        statusView.text = CHECKING_INPUT
    }

    override fun onResume() {
        super.onResume()
        val requested = intent.resolveInputId()
        if (requested.isNullOrBlank() || (inputId != null && requested != inputId)) {
            setInputAvailable(false)
            return
        }
        val current = SetupInputChecks(requested)
        checks = current
        if (setupRequest?.published == true) current.finishPublished() else current.verify {}
    }

    override fun onPause() {
        checks = null
        ChannelScanManager.removeListener(this)
        inputAvailable = false
        displayedScan = null
        scanButton.cancelPendingInputEvents()
        scanButton.isPressed = false
        scanButton.isEnabled = false
        progressBar.visibility = View.GONE
        statusView.text = CHECKING_INPUT
        epgTargets?.pause()
        super.onPause()
    }

    private fun verifyInput(action: (String?) -> Unit) {
        checks?.verify(action) ?: action(null)
    }

    private fun setInputAvailable(available: Boolean) {
        if (available && inputId == null) inputId = intent.resolveInputId()
        if (inputId == null) {
            statusView.setText(R.string.invalid_setup_request)
            scanButton.isEnabled = false
            return
        }
        val first = epgTargets == null
        if (first) epgTargets = DailyEpgSchedule.addSettings(this, layout, ::verifyInput)
        if (inputAvailable && available) return
        inputAvailable = available
        scanButton.cancelPendingInputEvents()
        scanButton.isPressed = false
        epgTargets?.setInput(inputId.takeIf { available })
        if (available) {
            scanButton.text = START_SCAN
            ChannelScanManager.addListener(this)
            if (first) statusView.showPendingBootSync()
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

    // 同一プロセスに戻ったBinderだけが元の要求を参照できる。画面やチューナーは保持しない。
    private class SavedRequest(
        val request: SetupScanRequest,
    ) : Binder()

    override fun onSaveInstanceState(outState: Bundle) {
        inputId?.let { outState.putString(STATE_INPUT_ID, it) }
        setupRequest?.let { outState.putBinder(STATE_SETUP_REQUEST, SavedRequest(it)) }
        super.onSaveInstanceState(outState)
    }

    override fun onScanStateChanged(state: ScanState) {
        runOnUiThread {
            if (isFinishing || isDestroyed || !inputAvailable) return@runOnUiThread
            if (ChannelScanManager.currentState() === state) renderScanState(state)
            if (setupRequest?.published == true) checks?.finishPublished()
        }
    }

    private fun renderScanState(state: ScanState) {
        val running = state as? ScanState.Running
        val progress = running?.progress
        val blocked = ChannelScanManager.isTunerReleaseBlocked()
        val canOperate = inputAvailable && setupRequest?.published != true
        scanButton.isEnabled = canOperate && running == null && !blocked
        displayedScan = running?.takeIf { canOperate && (progress == null || progress.candidate != null) }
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

    // 走査中でも中止操作を照合できるよう、走査用の実行キューとは分ける。
    private inner class SetupInputChecks(
        private val id: String,
    ) {
        private var pendingScan: ScanState? = null
        private var finishPending = false

        fun scanAction(
            target: ScanState,
            action: (String) -> Unit,
        ) {
            val pending = pendingScan
            val sameTarget =
                if (target is ScanState.Running && pending is ScanState.Running) {
                    target.generation == pending.generation && target.purpose == pending.purpose
                } else {
                    target === pending
                }
            if (sameTarget || finishPending) return
            pendingScan = target
            verify { verified ->
                if (pendingScan !== target) return@verify
                pendingScan = null
                if (verified != null && setupRequest?.published != true) action(verified)
            }
        }

        fun finishPublished() {
            if (finishPending) return
            finishPending = true
            verify { verified ->
                finishPending = false
                if (verified != null) {
                    setResult(RESULT_OK)
                    finish()
                }
            }
        }

        fun verify(action: (String?) -> Unit) {
            val wasAvailable = inputAvailable
            inputWorker.execute {
                val own = TisInputIdResolver.isOwnInputId(applicationContext, id)
                runOnUiThread {
                    // 先行する照合で入力を失ったら、待機していた操作を復帰時に実行しない。
                    val lost = wasAvailable && !inputAvailable
                    val current = checks === this && intent.resolveInputId() == id && !lost
                    if (!current || isFinishing || isDestroyed) {
                        action(null)
                    } else {
                        val available = scanStartAllowed(id, own)
                        setInputAvailable(available)
                        action(id.takeIf { available })
                    }
                }
            }
        }
    }

    companion object {
        private const val CHECKING_INPUT = "テレビ入力を確認しています。"
        private const val START_SCAN = "チャンネルスキャン開始"
        private const val CONTENT_PADDING_DP = 24
        private const val STATUS_TEXT_SIZE_SP = 18f
        private const val STATE_SETUP_REQUEST = "maleicacid.setupRequest"
        private const val STATE_INPUT_ID = "maleicacid.verifiedSetupInput"

        internal fun scanStartAllowed(
            candidateInputId: String?,
            isOwnInputId: Boolean,
        ): Boolean = !candidateInputId.isNullOrBlank() && isOwnInputId
    }

    override fun onDestroy() {
        inputWorker.shutdownNow()
        epgTargets?.setInput(null)
        ChannelScanManager.removeListener(this)
        super.onDestroy()
    }
}

// 押下後にボタンが無効になっても、配送待ちのクリックは届くことがある。
private fun Button.onEnabledClick(action: () -> Unit) {
    setOnClickListener { if (isEnabled) action() }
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
    // 診断の追加で、フォーカスを保ったボタンが画面外へ移動する場合がある。
    addOnLayoutChangeListener { _, _, _, _, bottom, _, _, _, oldBottom ->
        val button = findFocus() as? Button
        if (bottom != oldBottom && button != null) {
            val bounds = Rect(0, 0, button.width, button.height)
            button.requestRectangleOnScreen(bounds, true)
        }
    }
    root.addView(scroll)
    return root
}
