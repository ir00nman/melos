# Melos

Десктопный музыкальный плеер для Яндекс Музыки, VK Музыки, YouTube Music, SoundCloud и локальных файлов. Написан на Rust.

<p align="center">
  <img src="docs/img/hero.gif" alt="Все сервисы и локальные файлы в одном окне" width="820"><br>
  <sub>Все сервисы и локальные файлы в одном окне</sub>
</p>

## Возможности
- Ищет трек сразу во всех подключённых сервисах
- Скачивает треки в человеческих форматах в вашу папку
- Мало весит
- Кушает мало оперативки
- Бесплатная яндекс музыка (пока они не починят)

## Как это выглядит

<p align="center">
  <img src="docs/img/brain-collage.gif" alt="3D-Мозг реагирует на ударные, дропы и клики" width="720"><br>
  <sub>Реагирует на ударные, дропы и клики</sub>
</p>

<p align="center">
  <img src="docs/img/themes.gif" alt="Цвета интерфейса меняются под обложку" width="820"><br>
  <sub>Цвет интерфейса меняется под обложку</sub>
</p>

<p align="center">
  <img src="docs/img/immersion.gif" alt="Полноэкранный режим: только текст и анимация" width="820"><br>
  <sub>Полноэкранный режим</sub>
</p>

<p align="center">
  <img src="docs/img/eq.png" alt="10-полосный эквалайзер с пресетами" width="820"><br>
  <sub>10-полосный эквалайзер</sub>
</p>

<p align="center">
  <img src="docs/img/library.png" alt="Медиатека, очередь и загрузки" width="820"><br>
  <sub>Медиатека, очередь и загрузки</sub>
</p>

## Установка
Сборки для macOS, Windows и Linux лежат в [Releases](https://github.com/ir00nman/melos/releases).

## Сборка из исходников
```bash
cd MelosRust
cargo build --release
```

## Звук
Если на компьютере не стоит [VLC 3](https://www.videolan.org/vlc/), настоятельно рекоммендую поставить. Заметный приирост качества звука.

[Как устроено внутри](docs/ARCHITECTURE.md)
