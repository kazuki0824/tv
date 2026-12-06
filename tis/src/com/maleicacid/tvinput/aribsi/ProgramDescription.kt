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
        fun retainedDetails(description: String): String? {
            // BLOBの上限処理がジャンル名を短縮しても、標準列の旧補足と照合できる。
            val fullGenre =
                if (truncated && supplements.genreNames.isNotEmpty()) {
                    val suffix = if (supplements.scrambled == null) emptyList() else supplements.lines().takeLast(1)
                    val line = stripSuffix(description, suffix)?.substringAfterLast('\n')
                    line?.takeIf { it.startsWith(GENRE_PREFIX) }?.removePrefix(GENRE_PREFIX)
                } else {
                    null
                }
            val names = fullGenre?.split('、').orEmpty()
            val genreMatches =
                names.size == supplements.genreNames.size &&
                    names.zip(supplements.genreNames).all { (full, stored) -> full.startsWith(stored) }
            val previousSupplements =
                if (fullGenre != null &&
                    genreMatches
                ) {
                    supplements.copy(genreNames = listOf(fullGenre))
                } else {
                    supplements
                }
            return stripSuffix(description, previousSupplements.lines())
        }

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
            val sameLanguage = previous?.language != null && previous.language == current.language
            if (detailOnly && existing != null && sameLanguage) {
                return existing
            }
            val retained =
                if (existing != null && previous?.language != null && previous.language == current.language) {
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
