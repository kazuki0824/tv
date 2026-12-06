package com.maleicacid.tvinput.aribsi

/** TvProviderの長文欄に使う放送情報と表示書式。 */
data class ProgramDescription(
    val shortLanguage: String?,
    val extendedTexts: List<Pair<String, String>>,
    val extendedItems: List<AribExtendedItem>,
    val supplements: Supplements,
) {
    private val language: String?
        get() = shortLanguage ?: extendedTexts.firstOrNull()?.first ?: extendedItems.firstOrNull()?.languageCode

    fun render(fallbackBody: String = ""): String = renderDetails(details(fallbackBody))

    private fun renderDetails(details: String): String =
        (listOf(details) + supplements.lines()).filter(String::isNotBlank).joinToString("\n")

    private fun details(fallbackBody: String): String {
        val selected = language
        val body =
            if (extendedTexts.isEmpty()) {
                fallbackBody
            } else {
                extendedTexts.firstOrNull { (languageCode, _) -> languageCode == selected }?.second.orEmpty()
            }
        val items =
            extendedItems.filter { it.languageCode == selected }.map {
                if (it.itemDescription.isBlank()) it.itemText else "【${it.itemDescription}】${it.itemText}"
            }
        return (listOf(body) + items).filter(String::isNotBlank).joinToString("\n")
    }

    data class Supplements(
        val videoTexts: List<String>,
        val audioTexts: List<String>,
        val genreNames: List<String>,
        val scrambled: Boolean?,
    ) {
        fun lines(): List<String> =
            listOfNotNull(
                label("映像: ", videoTexts, "\n"),
                label("音声: ", audioTexts, "\n"),
                label(GENRE_PREFIX, genreNames, "、"),
                when (scrambled) {
                    true -> "放送種別: 有料放送"
                    false -> "放送種別: 無料放送"
                    null -> null
                },
            )

        private fun label(
            prefix: String,
            parts: List<String>,
            separator: String,
        ): String? =
            parts
                .filter(String::isNotEmpty)
                .joinToString(separator)
                .takeIf(String::isNotBlank)
                ?.let { prefix + it }
    }

    data class Previous(
        val language: String?,
        val supplements: Supplements,
        val truncated: Boolean,
    ) {
        fun retainedDetails(description: String): String? = stripSuffix(description, supplements.lines())

        private fun stripSuffix(
            description: String,
            supplements: List<String>,
        ): String? {
            val suffix = supplements.joinToString("\n")
            return when {
                suffix.isEmpty() -> description
                description == suffix -> ""
                description.endsWith("\n$suffix") -> description.removeSuffix("\n$suffix")
                else -> null
            }
        }
    }

    data class Merge(
        val current: ProgramDescription,
        val previous: Previous?,
    ) {
        fun render(
            existing: String?,
            detailOnly: Boolean = false,
        ): String? {
            val retained =
                if (existing != null && previous?.language != null && previous.language == current.language) {
                    // 別言語の詳細更新では補足も変わらず、標準列にだけ残る切詰め前の本文全体を使える。
                    if (detailOnly) return existing
                    previous.retainedDetails(existing)
                } else {
                    null
                }
            return when {
                retained != null -> current.renderDetails(retained)
                current.extendedTexts.isNotEmpty() || current.extendedItems.isNotEmpty() -> current.render()
                else -> null
            }
        }
    }

    companion object {
        private const val GENRE_PREFIX = "ジャンル: "
    }
}
