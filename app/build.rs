fn main() {
    // Стиль стандартных виджетов (кнопки, поле ввода, переключатель); светлый или тёмный - по
    // Palette.color-scheme, его ставит окно по теме.
    // Переводы строк `@tr()` вшиваются в бинарник: `translations/<язык>/LC_MESSAGES/smpx.po`.
    // Исходный язык - русский; контекст (имя компонента) не используется, чтобы одна строка
    // переводилась один раз во всех окнах.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app-window.slint", config)
        .expect("не удалось собрать интерфейс Slint");
}
