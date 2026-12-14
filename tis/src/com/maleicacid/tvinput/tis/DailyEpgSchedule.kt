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

    // 画面が持つ時刻設定と対象局の操作を一緒に終了する。
    class TargetSelection(
        private val activity: Activity,
        private val verifyInput: ((String?) -> Unit) -> Unit,
    ) {
        private var timeDialog: TimePickerDialog? = null
        val clock =
            Button(activity).apply {
                setOnClickListener { if (isEnabled) showTimeSelection() }
            }

        private var pendingSave: ((String?) -> Unit)? = null
        private var discardResult = false
        private var dialog: AlertDialog? = null
        val button =
            Button(activity).apply {
                setText(R.string.daily_epg_targets)
                setOnClickListener {
                    if (!isEnabled || visibility != Button.VISIBLE || timeDialog != null) return@setOnClickListener
                    isEnabled = false
                    discardResult = false
                    verifyInput { id ->
                        if (id == null || discardResult) isEnabled = true else chooseChannels(id)
                    }
                }
            }

        init {
            refreshTime()
        }

        private fun refreshTime() {
            val displayTime = time(activity).format(DateTimeFormatter.ofPattern("HH:mm"))
            clock.text = activity.getString(R.string.daily_epg_time, displayTime)
        }

        private fun showTimeSelection() {
            if (timeDialog != null || dialog != null) return
            // 時刻設定を先に開いたら、応答待ちの局一覧を表示しない。
            discardResult = true
            val current = time(activity)
            lateinit var picker: TimePickerDialog
            picker =
                TimePickerDialog(activity, { _, hour, minute ->
                    if (picker === timeDialog && clock.isEnabled) {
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
            clock.isEnabled = !completing
            if (completing) {
                val open = timeDialog
                timeDialog = null
                open?.dismiss()
                closeSelection()
            }
        }

        fun pause() {
            button.visibility = Button.GONE
            button.cancelPendingInputEvents()
            button.isPressed = false
            discardResult = true
            dialog?.hide()
        }

        fun setInput(id: String?) {
            if (id == null) {
                pause()
                closeSelection()
            } else {
                refreshTime()
                button.visibility = Button.VISIBLE
                dialog?.show()
            }
            finishSave(id)
        }

        // 受理済みの保存は残し、終了用の照合中は表示中・取得中の選択を閉じる。
        private fun closeSelection() {
            discardResult = true
            val open = dialog ?: return
            dialog = null
            open.dismiss()
            button.isEnabled = true
        }

        private fun finishSave(id: String?) {
            val save = pendingSave ?: return
            pendingSave = null
            button.isEnabled = true
            save(id)
        }

        private fun chooseChannels(id: String) {
            Thread {
                val result = TvProviderWriter(activity.applicationContext, id).existingChannelsResult()
                activity.runOnUiThread {
                    if (discardResult || activity.isFinishing || activity.isDestroyed) {
                        button.isEnabled = true
                        return@runOnUiThread
                    }
                    verifyInput { current ->
                        if (discardResult || current != id) {
                            button.isEnabled = true
                        } else {
                            result
                                .onSuccess { channels -> showSelection(id, channels) }
                                .onFailure {
                                    button.isEnabled = true
                                    val message = R.string.daily_epg_channels_unavailable
                                    Toast.makeText(activity, message, Toast.LENGTH_SHORT).show()
                                }
                        }
                    }
                }
            }.start()
        }

        private fun saveSelection(
            source: DialogInterface,
            id: String,
            keys: Set<String>?,
        ) {
            if (source !== dialog) return
            // 決定済みの選択だけを同じ画面に残し、一時停止を挟んだら再開時の照合で確定する。
            dialog = null
            val decision = Any()
            latestSelection = decision
            pendingSave = { current ->
                if (current == id && latestSelection === decision) {
                    val editor = preferences(activity).edit()
                    if (keys == null) editor.remove("services") else editor.putStringSet("services", keys)
                    editor.apply()
                }
            }
            verifyInput { current ->
                if (button.visibility == Button.VISIBLE) finishSave(current)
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
            val selection =
                AlertDialog
                    .Builder(activity)
                    .setTitle(R.string.daily_epg_targets)
                    .setMultiChoiceItems(names, checked) { _, i, value ->
                        checked[i] = value
                    }.setPositiveButton(android.R.string.ok, null)
                    .setNeutralButton(R.string.daily_epg_all_services, null)
                    .setNegativeButton(android.R.string.cancel, null)
                    .setOnDismissListener { source ->
                        if (source === dialog) {
                            dialog = null
                            button.isEnabled = true
                        }
                    }.create()
            dialog = selection
            selection.show()
            // 標準のDialogInterfaceリスナーは後から配送されるため、決定は実ボタンのクリック中に受け付ける。
            selection.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener {
                if (selection !== dialog || !selection.isShowing) return@setOnClickListener
                val keys = channels.filterIndexed { i, _ -> checked[i] }.map(::identity).toSet()
                saveSelection(selection, id, keys)
                selection.dismiss()
            }
            selection.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener {
                if (selection !== dialog || !selection.isShowing) return@setOnClickListener
                saveSelection(selection, id, null)
                selection.dismiss()
            }
        }
    }
}
