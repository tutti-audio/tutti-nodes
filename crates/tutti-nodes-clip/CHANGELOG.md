# Changelog

## Unreleased

- `ClipConfig` saves and loads with the `serde` feature. What `Clip::new` refuses of a config, it refuses of one that was read back.
- **Breaking:** the sound is not a part of `ClipConfig`, which is no longer generic. `ClipConfig::new(start)` takes the start alone, and `Clip::new(transport, sound, config)` takes the sound beside it. `ClipConfig::sound` is gone.
- **Breaking:** `ClipControls::config` returns where and how the clip plays, and `ClipControls::sound` what it plays. `set` keeps the sound; `set_sound(sound, config)` gives another one, with its config, in one step. `sound_and_config` reads both at once.
- **Breaking:** `set_changes` takes and gives back `(ClipSound, ClipConfig)` pairs. `check_changes` says what it would answer, without doing it.
- **Breaking:** `ClipConfig::apply_changes` is gone: `ClipControls::set_changes` does the same to what a clip has.
- A clip whose start or time map is very far out, such as 1e15 beats before the song, no longer overflows on the audio thread: it panicked there in a debug build, and with a kept pitch in a release build too.
