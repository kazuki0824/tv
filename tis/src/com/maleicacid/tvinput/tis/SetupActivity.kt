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
    private lateinit var diagnosticsView: TextView
    private lateinit var progressBar: ProgressBar
    private lateinit var scanButton: Button
    private lateinit var cancelButton: Button
    private var epgTargets: DailyEpgSchedule.TargetSelection? = null
    private var displayedStart: ScanState? = null
        set(value) {
            if (field !== value) scanButton.discardClick()
            field = value
        }

    private var displayedScan: ScanState.Running? = null
        set(value) {
            if (!field.sameScan(value)) {
                // 旧表示で押したキーと、タッチを離してから配送されるクリックを次の走査に渡さない。
                cancelButton.discardClick()
            }
            field = value
            cancelButton.isEnabled = value != null
        }

    private lateinit var layout: LinearLayout
    private val inputWorker = Executors.newSingleThreadExecutor()

    @Volatile private var checks: SetupInputChecks? = null
    private var resumeFocus: (() -> Unit)? = null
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
        // 元の操作が失効したときは、方向キーで移動するまで新しい中止ボタンへ自動遷移させない。
        statusView.setOnFocusChangeListener { view, focused -> if (!focused) view.isFocusable = false }
        diagnosticsView = TextView(this)
        progressBar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal)
        scanButton =
            Button(this).apply {
                text = START_SCAN
                isEnabled = false
                onEnabledClick { checks?.startOrRetry() }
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
        if (inputAvailable || scanButton.isEnabled) resumeFocus = rememberFocus()
        ChannelScanManager.removeListener(this)
        inputAvailable = false
        displayedScan = null
        displayedStart = null
        scanButton.discardClick()
        scanButton.isEnabled = false
        diagnosticsView.text = null
        progressBar.visibility = View.GONE
        statusView.text = CHECKING_INPUT
        epgTargets?.pause()
        super.onPause()
    }

    private fun rememberFocus(): (() -> Unit)? {
        val button = layout.findFocus()
        if (button !is Button || button !in listOf(scanButton, cancelButton, epgTargets?.button)) return null
        val previous = displayedScan
        val wasAvailable = inputAvailable
        // 照合中に時刻ボタンへ自動遷移させず、利用者の方向キー操作は優先する。
        statusView.isFocusable = true
        if (!statusView.requestFocus()) statusView.isFocusable = false
        return {
            val sameTarget =
                when (button) {
                    scanButton -> inputAvailable == wasAvailable
                    cancelButton -> previous.sameScan(displayedScan)
                    else -> true
                }
            if (statusView.isFocused && button.isEnabled && sameTarget) {
                button.requestFocus()
            }
        }
    }

    private fun setInputAvailable(available: Boolean) {
        if (available && inputId == null) inputId = intent.resolveInputId()
        if (inputId == null) {
            statusView.setText(R.string.invalid_setup_request)
            scanButton.isEnabled = false
            return
        }
        if (epgTargets == null) {
            epgTargets =
                DailyEpgSchedule.addSettings(this, layout) { isRequestCurrent, action ->
                    checks?.verify(isRequestCurrent, action = action) ?: action(null)
                }
            layout.addView(diagnosticsView)
        }
        if (inputAvailable && available) return
        if (available && scanButton.isEnabled && scanButton.isFocused) {
            statusView.isFocusable = true
            if (!statusView.requestFocus()) statusView.isFocusable = false
        }
        inputAvailable = available
        scanButton.discardClick()
        epgTargets?.setInput(inputId.takeIf { available })
        if (available) {
            scanButton.text = START_SCAN
            ChannelScanManager.addListener(this)
        } else {
            ChannelScanManager.removeListener(this)
            displayedScan = null
            displayedStart = null
            diagnosticsView.text = null
            progressBar.visibility = View.GONE
            statusView.text = "テレビ入力を確認できません。入力が戻ったら再確認してください。"
            scanButton.text = "テレビ入力を再確認"
            scanButton.isEnabled = true
            setResult(RESULT_CANCELED)
        }
        resumeFocus?.invoke()
        resumeFocus = null
    }

    private fun onScanStartRejected(failure: ScanState.Failed?) {
        val snapshot = ChannelScanManager.currentSnapshot()
        if (failure == null || failure === snapshot.state) renderScanState(snapshot)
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

    override fun onScanStateChanged(snapshot: ChannelScanManager.Snapshot) {
        runOnUiThread {
            if (isFinishing || isDestroyed || !inputAvailable) return@runOnUiThread
            val current = ChannelScanManager.currentSnapshot()
            if (current.state === snapshot.state && current.releaseStatus == snapshot.releaseStatus) {
                renderScanState(snapshot)
            }
            if (setupRequest?.published == true) checks?.finishPublished()
        }
    }

    private fun renderScanState(snapshot: ChannelScanManager.Snapshot) {
        val state = snapshot.state
        val running = state as? ScanState.Running
        val progress = running?.progress
        val blocked = snapshot.releaseStatus == ChannelScanManager.ReleaseStatus.BLOCKED
        val canOperate = inputAvailable && setupRequest?.published != true
        displayedStart = state.takeIf { canOperate && snapshot.canStartFrom() }
        scanButton.isEnabled = displayedStart != null
        displayedScan = running?.takeIf { canOperate && it.acceptsCancel }
        progressBar.visibility = if (progress == null) View.GONE else View.VISIBLE
        if (progress != null) {
            progressBar.max = progress.total
            progressBar.progress = progress.completed
        }
        diagnosticsView.text =
            when (state) {
                is ScanState.Completed -> {
                    state.result.diagnostics.joinToString("\n") { "${it.candidate.displayChannel}: ${it.message}" }
                }

                is ScanState.Failed -> {
                    val publication =
                        state.publicationFailures.map {
                            val service = it.serviceKey?.let { key -> "$key " }.orEmpty()
                            "$service${it.operation}: ${it.message}"
                        }
                    (state.finalizationDiagnostics + publication).joinToString("\n")
                }

                else -> {
                    null
                }
            }
        val waitingForRelease = snapshot.releaseStatus == ChannelScanManager.ReleaseStatus.PENDING
        val status = scanStatusText(state, blocked, waitingForRelease)
        statusView.text =
            if (DirectBootGuard.isPending(applicationContext)) {
                getString(R.string.boot_epg_sync_pending_status, status, "SetupActivity.renderScanState")
            } else {
                status
            }
    }

    // 走査中でも中止操作を照合できるよう、走査用の実行キューとは分ける。
    private inner class SetupInputChecks(
        private val id: String,
    ) {
        @Volatile private var pendingScan: ScanState? = null
        private var finishPending = false
        private var retryPending = false

        fun startOrRetry() {
            val state = displayedStart
            when {
                setupRequest?.published == true -> {
                    finishPublished()
                }

                state == null -> {
                    // 入力の手動再確認は走査状態から独立し、成功時には購読だけを再開する。
                    if (!inputAvailable && !retryPending) {
                        retryPending = true
                        verify { retryPending = false }
                    }
                }

                ChannelScanManager.currentSnapshot().canStartFrom(state) -> {
                    scanAction(state) { verified ->
                        if (state === displayedStart) {
                            val accepted =
                                ChannelScanManager.startIfIdle(
                                    this@SetupActivity,
                                    verified,
                                    state,
                                    ::onScanStartRejected,
                                )
                            if (accepted != null) setupRequest = accepted
                        }
                    }
                }
            }
        }

        fun scanAction(
            target: ScanState,
            action: (String) -> Unit,
        ) {
            if (target.matchesScanAction(pendingScan) || finishPending) return
            pendingScan = target
            verify(isRequestCurrent = { scanActionIsCurrent(target) }) { verified ->
                if (pendingScan !== target) return@verify
                pendingScan = null
                if (verified != null && setupRequest?.published != true) action(verified)
            }
        }

        private fun scanActionIsCurrent(target: ScanState): Boolean {
            if (pendingScan !== target) return false
            val snapshot = ChannelScanManager.currentSnapshot()
            return if (target is ScanState.Running) {
                val current = snapshot.state as? ScanState.Running
                target.sameScan(current) && current?.acceptsCancel == true
            } else {
                snapshot.canStartFrom(target)
            }
        }

        private fun ScanState.matchesScanAction(other: ScanState?): Boolean =
            if (this is ScanState.Running) sameScan(other as? ScanState.Running) else this === other

        fun finishPublished() {
            if (finishPending) return
            finishPending = true
            pendingScan = null
            epgTargets?.setCompleting(true)
            verify(allowInputRecovery = true) { verified ->
                finishPending = false
                if (verified == null && checks === this) epgTargets?.setCompleting(false)
                if (verified != null) {
                    epgTargets?.setInput(verified)
                    setResult(RESULT_OK)
                    finish()
                }
            }
        }

        fun verify(
            isRequestCurrent: () -> Boolean = { true },
            allowInputRecovery: Boolean = false,
            action: (String?) -> Unit,
        ) {
            val wasAvailable = inputAvailable
            inputWorker.execute {
                // 失効後もUIでの後始末は行い、未着手のBinder呼び出しだけを省く。
                val own =
                    checks === this && isRequestCurrent() && TisInputIdResolver.isOwnInputId(applicationContext, id)
                runOnUiThread {
                    // 先行する照合で入力を失ったら、待機していた操作を復帰時に実行しない。
                    val lost = !allowInputRecovery && wasAvailable && !inputAvailable
                    val sameInput = checks === this && intent.resolveInputId() == id && !lost
                    val current = sameInput && isRequestCurrent()
                    if (!current || isFinishing || isDestroyed) {
                        action(null)
                    } else {
                        val available = scanStartAllowed(id, own)
                        // 購読を外す前に、通知待ちの自要求の公開成功を拾う。
                        val finishAfterFailure = !available && !allowInputRecovery && setupRequest?.published == true
                        setInputAvailable(available)
                        action(id.takeIf { available })
                        if (finishAfterFailure) finishPublished()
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
        epgTargets?.setCompleting(true)
        epgTargets?.setInput(null)
        ChannelScanManager.removeListener(this)
        super.onDestroy()
    }
}

private val ScanState.Running.acceptsCancel: Boolean
    get() = progress?.let { it.candidate != null } ?: true

private fun ScanState.Running?.sameScan(other: ScanState.Running?): Boolean =
    this?.generation == other?.generation && this?.purpose == other?.purpose

// 押下後にボタンが無効になっても、配送待ちのクリックは届くことがある。
private fun Button.discardClick() {
    cancelPendingInputEvents()
    isPressed = false
}

private fun Button.onEnabledClick(action: () -> Unit) {
    setOnClickListener { if (isEnabled) action() }
}

private fun Intent?.resolveInputId(): String? {
    val extras = this?.extras
    return extras?.getString("android.media.tv.extra.INPUT_ID")
        ?: extras?.getString("android.media.tv.extra.input_id")
        ?: this?.getStringExtra("inputId")
}

private fun scanStatusText(
    state: ScanState,
    blocked: Boolean,
    waitingForRelease: Boolean,
): String {
    val result =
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
                val unit = if (state.purpose == ScanPurpose.SETUP_SCAN) "選局候補数（BSはTSごと）" else "スキャン数"
                "${purposeLabel(state.purpose)} 完了\n" +
                    "$unit=${state.result.scanned} 公開数=${state.result.published}"
            }

            is ScanState.Failed -> {
                "${purposeLabel(state.purpose)} 失敗: ${state.message}"
            }

            is ScanState.Cancelled -> {
                "${purposeLabel(state.purpose)} 中止"
            }
        }
    return when {
        blocked -> "$RELEASE_WARNING\n前回の結果　$result"
        waitingForRelease -> "$result\n前のスキャンを終了中です。表示が続く場合は、もう一度「チャンネルスキャン開始」を押してください。"
        else -> result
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
    // 結果や警告の行数が変わった場合も、決定先のボタンを表示範囲に収める。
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
