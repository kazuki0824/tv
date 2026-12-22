package com.maleicacid.tvinput.tis

import android.media.tv.TvContentRating
import com.maleicacid.tvinput.common.ServiceKey

/** Session executor内で所有する、現在番組の一時解除。 */
internal class TemporaryContentUnblocks {
    private data class ProgramIdentity(
        val serviceKey: ServiceKey,
        val eventId: Int,
    )

    private data class Expiry(
        val utcMillis: Long,
        val elapsedMillis: Long,
    )

    private var programIdentity: ProgramIdentity? = null
    private val grants = linkedMapOf<TvContentRating, Expiry>()

    val hasGrants: Boolean get() = grants.isNotEmpty()

    fun updateProgram(
        serviceKey: ServiceKey?,
        eventId: Int?,
    ) {
        val identity = if (serviceKey != null && eventId != null) ProgramIdentity(serviceKey, eventId) else null
        if (programIdentity != identity) grants.clear()
        programIdentity = identity
    }

    // 入力拒否・未準備・失敗を発生点で返し、成功経路を深い入れ子にしない。
    @Suppress("ReturnCount")
    fun grant(
        rating: TvContentRating,
        endTimeMillis: Long,
        nowUtcMillis: Long,
        nowElapsedMillis: Long,
    ): Boolean {
        expire(nowUtcMillis, nowElapsedMillis)
        if (programIdentity == null || nowElapsedMillis < 0 || endTimeMillis <= nowUtcMillis) return false
        val elapsedDeadline =
            try {
                Math.addExact(nowElapsedMillis, Math.subtractExact(endTimeMillis, nowUtcMillis))
            } catch (_: ArithmeticException) {
                return false
            }
        // 同じ認証通知の再送や番組延長で既存の解除期限を延ばさない。
        grants.putIfAbsent(rating, Expiry(endTimeMillis, elapsedDeadline))
        return true
    }

    fun contains(
        rating: TvContentRating,
        nowUtcMillis: Long,
        nowElapsedMillis: Long,
    ): Boolean {
        expire(nowUtcMillis, nowElapsedMillis)
        return rating in grants
    }

    fun restrictEnd(
        endTimeMillis: Long,
        nowUtcMillis: Long,
        nowElapsedMillis: Long,
    ) {
        expire(nowUtcMillis, nowElapsedMillis)
        if (endTimeMillis <= nowUtcMillis) {
            grants.clear()
            return
        }
        val deadline =
            try {
                Math.addExact(nowElapsedMillis, Math.subtractExact(endTimeMillis, nowUtcMillis))
            } catch (_: ArithmeticException) {
                grants.clear()
                return
            }
        grants.replaceAll { _, expiry ->
            Expiry(minOf(expiry.utcMillis, endTimeMillis), minOf(expiry.elapsedMillis, deadline))
        }
    }

    fun nextDelayMillis(
        nowUtcMillis: Long,
        nowElapsedMillis: Long,
    ): Long? {
        expire(nowUtcMillis, nowElapsedMillis)
        return grants.values.minOfOrNull { it.elapsedMillis - nowElapsedMillis }
    }

    fun expire(
        nowUtcMillis: Long,
        nowElapsedMillis: Long,
    ) {
        grants.entries.removeAll {
            nowElapsedMillis < 0 || nowUtcMillis >= it.value.utcMillis || nowElapsedMillis >= it.value.elapsedMillis
        }
    }

    fun clear() {
        grants.clear()
        programIdentity = null
    }
}
