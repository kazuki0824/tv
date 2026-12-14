package com.maleicacid.tvinput.tis

import android.app.Activity
import android.app.AlarmManager
import android.app.AlertDialog
import android.app.PendingIntent
import android.app.TimePickerDialog
import android.content.Context
import android.content.DialogInterface
import android.content.Intent
import android.widget.Button
import android.widget.LinearLayout
import android.widget.Toast
import com.maleicacid.tvinput.R
import com.maleicacid.tvinput.db.ChannelRecord
import java.time.LocalTime
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter

internal object DailyEpgSchedule {
    const val ACTION = "com.maleicacid.tvinput.DAILY_EPG"

    // 局設定は全画面で一つ。メインスレッドで最後に決定した操作だけが保存できる。
    private var latestSelection: Any? = null
    private val defaultTime = LocalTime.parse("23:00")

    private fun preferences(context: Context) =
        context.createDeviceProtectedStorageContext().getSharedPreferences("daily_epg", Context.MODE_PRIVATE)

    private fun time(context: Context): LocalTime {
        val value = preferences(context).getString("time", null)
        return value?.let(LocalTime::parse) ?: defaultTime
    }

    internal fun next(
        now: ZonedDateTime,
        time: LocalTime,
    ): ZonedDateTime {
        val today = now.toLocalDate().atTime(time).atZone(now.zone)
        return if (today.isAfter(now)) {
            today
        } else {
            now
                .toLocalDate()
                .plusDays(1)
                .atTime(time)
                .atZone(now.zone)
        }
    }

    fun arm(
        context: Context,
        onlyIfAbsent: Boolean = false,
    ) {
        val alarm = context.getSystemService(AlarmManager::class.java) ?: return
        val intent = Intent(context, EpgBootSyncReceiver::class.java).setAction(ACTION)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_ONE_SHOT
        val lookupFlags = flags or PendingIntent.FLAG_NO_CREATE
        if (onlyIfAbsent && PendingIntent.getBroadcast(context, 0, intent, lookupFlags) != null) return
        val pending = PendingIntent.getBroadcast(context, 0, intent, flags)
        val nextRun = next(ZonedDateTime.now(), time(context)).toInstant()
        alarm.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, nextRun.toEpochMilli(), pending)
    }

    private fun identity(channel: ChannelRecord): String =
        with(channel.serviceKey) {
            "$originalNetworkId/$transportStreamId/$serviceId"
        }

    fun targets(
        context: Context,
        channels: List<ChannelRecord>,
    ): List<ChannelRecord> {
        val selected = preferences(context).getStringSet("services", null) ?: return channels
        return channels.filter { identity(it) in selected }
    }

    fun addSettings(
        activity: Activity,
        layout: LinearLayout,
        verifyInput: ((String?) -> Unit) -> Unit,
    ): TargetSelection =
        TargetSelection(activity, verifyInput).also {
            layout.addView(it.clock)
            layout.addView(it.button)
        }

    // 入力の照合とダイアログの寿命を同じ画面の状態で管理する。
    @Suppress("TooManyFunctions")
    class TargetSelection(
        private val activity: Activity,
        private val verifyInput: ((String?) -> Unit) -> Unit,
    ) {
        private var timeDialog: TimePickerDialog? = null
        val clock =
            Button(activity).apply {
                setOnClickListener { if (isEnabled) showTimeSelection() }
            }

        private sealed interface Selection {
            class Listing(
                val inputId: String,
            ) : Selection {
                var discarded = false
            }

            class Choosing(
                val dialog: AlertDialog,
            ) : Selection

            class Decided(
                val inputId: String,
                val keys: Set<String>?,
            ) : Selection
        }

        private var selection: Selection? = null
        private var inputId: String? = null
        private var completing = false
        val button =
            Button(activity).apply {
                setText(R.string.daily_epg_targets)
                setOnClickListener { beginSelection() }
            }

        init {
            refreshTime()
            renderSelection()
        }

        private fun renderSelection() {
            button.visibility = if (inputId == null) Button.GONE else Button.VISIBLE
            button.isEnabled = selection == null && !completing
            clock.isEnabled = !completing
        }

        private fun beginSelection() {
            val id = inputId ?: return
            if (selection != null || completing || timeDialog != null) return
            val listing = Selection.Listing(id)
            selection = listing
            renderSelection()
            verifyInput { current ->
                if (!listing.discarded && current == id) chooseChannels(listing) else clearSelection(listing)
            }
        }

        private fun refreshTime() {
            val displayTime = time(activity).format(DateTimeFormatter.ofPattern("HH:mm"))
            clock.text = activity.getString(R.string.daily_epg_time, displayTime)
        }

        private fun showTimeSelection() {
            if (timeDialog != null || selection is Selection.Choosing || completing) return
            // 時刻設定を先に開いたら、応答待ちの局一覧を表示しない。
            (selection as? Selection.Listing)?.discarded = true
            val current = time(activity)
            lateinit var picker: TimePickerDialog
            picker =
                TimePickerDialog(activity, { _, hour, minute ->
                    if (picker === timeDialog && !completing) {
                        val editor = preferences(activity).edit()
                        editor.putString("time", LocalTime.of(hour, minute).toString())
                        editor.apply()
                        arm(activity)
                        refreshTime()
                    }
                }, current.hour, current.minute, true)
            timeDialog = picker
            picker.setOnDismissListener { if (timeDialog === picker) timeDialog = null }
            picker.show()
        }

        fun setCompleting(completing: Boolean) {
            this.completing = completing
            if (completing) {
                val open = timeDialog
                timeDialog = null
                open?.dismiss()
                closeUnconfirmedSelection()
            }
            renderSelection()
        }

        fun pause() {
            inputId = null
            button.cancelPendingInputEvents()
            button.isPressed = false
            (selection as? Selection.Listing)?.discarded = true
            (selection as? Selection.Choosing)?.dialog?.hide()
            renderSelection()
        }

        fun setInput(id: String?) {
            inputId = id
            if (id == null) {
                button.cancelPendingInputEvents()
                button.isPressed = false
                closeUnconfirmedSelection()
            } else {
                refreshTime()
                (selection as? Selection.Choosing)?.dialog?.show()
            }
            (selection as? Selection.Decided)?.let { finishSave(it, id) }
            renderSelection()
        }

        // 一覧取得は応答を受け取るまで枠を保持し、入力の消失と復帰で二重に起動しない。
        private fun closeUnconfirmedSelection() {
            when (val current = selection) {
                is Selection.Listing -> {
                    current.discarded = true
                }

                is Selection.Choosing -> {
                    clearSelection(current)
                    current.dialog.dismiss()
                }

                else -> {
                    Unit
                }
            }
        }

        private fun clearSelection(expected: Selection) {
            if (selection !== expected) return
            selection = null
            renderSelection()
        }

        private fun finishSave(
            decision: Selection.Decided,
            verifiedId: String?,
        ) {
            if (selection !== decision) return
            clearSelection(decision)
            if (verifiedId != decision.inputId || latestSelection !== decision) return
            val editor = preferences(activity).edit()
            if (decision.keys == null) editor.remove("services") else editor.putStringSet("services", decision.keys)
            editor.apply()
        }

        private fun chooseChannels(listing: Selection.Listing) {
            Thread {
                val result = TvProviderWriter(activity.applicationContext, listing.inputId).existingChannelsResult()
                activity.runOnUiThread {
                    if (listing.discarded || activity.isFinishing || activity.isDestroyed) {
                        clearSelection(listing)
                        return@runOnUiThread
                    }
                    verifyInput { current ->
                        if (listing.discarded || current != listing.inputId) {
                            clearSelection(listing)
                        } else {
                            result
                                .onSuccess { channels -> showSelection(listing.inputId, channels) }
                                .onFailure {
                                    clearSelection(listing)
                                    val message = R.string.daily_epg_channels_unavailable
                                    Toast.makeText(activity, message, Toast.LENGTH_SHORT).show()
                                }
                        }
                    }
                }
            }.start()
        }

        private fun saveSelection(
            source: AlertDialog,
            id: String,
            keys: Set<String>?,
        ) {
            if (inputId != id || completing || (selection as? Selection.Choosing)?.dialog !== source) return
            // 一時停止中の応答では確定せず、再開時に照合した入力で決める。
            val decision = Selection.Decided(id, keys)
            latestSelection = decision
            selection = decision
            verifyInput { current ->
                if (inputId != null) finishSave(decision, current)
            }
        }

        private fun showSelection(
            id: String,
            channels: List<ChannelRecord>,
        ) {
            val prefs = preferences(activity)
            val selected = prefs.getStringSet("services", null)
            val checked = BooleanArray(channels.size) { selected == null || identity(channels[it]) in selected }
            val names = channels.map { "${it.displayNumber} ${it.displayName}" }.toTypedArray()
            val dialog =
                AlertDialog
                    .Builder(activity)
                    .setTitle(R.string.daily_epg_targets)
                    .setMultiChoiceItems(names, checked) { _, i, value ->
                        checked[i] = value
                    }.setPositiveButton(android.R.string.ok, null)
                    .setNeutralButton(R.string.daily_epg_all_services, null)
                    .setNegativeButton(android.R.string.cancel, null)
                    .setOnDismissListener { source ->
                        val choosing = selection as? Selection.Choosing
                        if (choosing != null && source === choosing.dialog) clearSelection(choosing)
                    }.create()
            selection = Selection.Choosing(dialog)
            dialog.show()
            // 標準のDialogInterfaceリスナーは後から配送されるため、決定は実ボタンのクリック中に受け付ける。
            dialog.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener {
                if (!dialog.isShowing) return@setOnClickListener
                val keys = channels.filterIndexed { i, _ -> checked[i] }.map(::identity).toSet()
                saveSelection(dialog, id, keys)
                dialog.dismiss()
            }
            dialog.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener {
                if (!dialog.isShowing) return@setOnClickListener
                saveSelection(dialog, id, null)
                dialog.dismiss()
            }
        }
    }
}
