[English](README.md) | [Русский](README.ru.md)

# Starkee DiskMap

<img src="icongit.png" width="96" height="96" alt="Иконка Starkee DiskMap">

[GitHub](https://github.com/Midnightful/starkee-diskmap) · [Скачать](https://github.com/Midnightful/starkee-diskmap/releases)

Starkee DiskMap — нативный анализатор дискового пространства для Windows 10 и 11 (x64). Просканируйте диск или папку, чтобы увидеть крупные файлы в дереве, разбивке по расширениям и интерактивной карте или кольцевой диаграмме.

![Starkee DiskMap](docs/il.png)

## Возможности

- Прямое чтение MFT для корня тома NTFS и обычный обход каталогов через Win32.
- Фильтры размера и возраста, поиск возможных дубликатов, предпросмотр файлов и мониторинг USN на NTFS.
- Снимки сканов, сравнение и экспорт автономных отчётов HTML, JSON или CSV.
- Просмотр жёстких ссылок и Junction, диагностика блокировок и перенос между дисками с проверкой копии.
- Портативный режим и опциональный пункт в меню Проводника.

Язык интерфейса определяется по языку отображения Windows. Русский интерфейс включается на русской Windows, для остальных языков используется английский. CLI и автономные HTML-отчёты остаются на английском.

## Сборка и запуск

В Developer PowerShell for Visual Studio с установленными MSVC Build Tools и Windows SDK:

~~~powershell
cargo build --release --locked
.\target\release\starkee-diskmap.exe
~~~

Чтобы открыть папку из терминала или получить текстовый отчёт:

~~~powershell
.\target\release\starkee-diskmap.exe D:\Projects
.\target\release\starkee-diskmap.exe C:\ --cli | Out-Host
~~~

Выберите диск или папку и нажмите **Сканировать**. **Ctrl+K** открывает палитру команд. Для просмотра медиа нужны ffmpeg и ffprobe в PATH.

## Как помочь проекту

Перед отправкой изменений проверьте **cargo fmt --all -- --check** и **cargo test --locked**. Английские строки находятся в коде интерфейса. Переводы лежат в **src/locales** в UTF-8 TSV. В первом столбце — английская строка, во втором — перевод. Для нового языка добавьте каталог и его идентификатор в **src/i18n.rs**. Если перевод отсутствует, отображается английская строка.

## Поддержка

Поддержать разработку можно на [Boosty](https://boosty.to/midnightful) или [lavatop](https://app.lava.top/midnightful?tabId=donate).
