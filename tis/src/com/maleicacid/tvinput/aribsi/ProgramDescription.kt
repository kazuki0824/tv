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

    fun render(): String = renderDetails(details())

    private fun renderDetails(details: String): String =
        (listOf(details) + supplements.lines()).filter(String::isNotBlank).joinToString("\n")

    private fun details(): String {
        val selected = language
        val body = extendedTexts.firstOrNull { (languageCode, _) -> languageCode == selected }?.second.orEmpty()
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

    data class Merge(
        val current: ProgramDescription,
        val previousSupplements: Supplements?,
    ) {
        fun render(
            existing: String?,
            detailOnly: Boolean = false,
        ): String {
            if (existing == null || previousSupplements == null) return current.render()
            // Rustで表示言語の保持が確定済み。BLOBで切り詰められた本文は標準列の書式のまま使う。
            val suffix = previousSupplements.lines().joinToString("\n")
            return when {
                detailOnly -> existing
                suffix.isEmpty() -> current.renderDetails(existing)
                existing == suffix -> current.renderDetails("")
                existing.endsWith("\n$suffix") -> current.renderDetails(existing.removeSuffix("\n$suffix"))
                else -> existing
            }
        }
    }

    companion object {
        private const val GENRE_PREFIX = "ジャンル: "
    }
}
