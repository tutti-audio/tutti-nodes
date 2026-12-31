# Changelog

## Unreleased

- **Breaking:** `ClipLosses::not_loaded` is an upper bound on the frames a late page changes: the silent ones, and those within 64 of one, the fade to silence and the fade back among them. A page that comes before the fade is heard now leaves no dip and counts nothing; before, it left a fade out and in that was not counted. A clip whose sound cannot be read now counts the fade out of what it had and nothing after it; `ClipControls::fault` tells of the silence, which before was counted for as long as the clip was not asleep.
- **Breaking:** `ClipControls::is_ready` answers for the song, the config and the retries as they are now. It is `false` from the call that changes one of them until a block has seen that what the clip needs is read, a waiting command too. Before, it could be `true` for what was asked earlier. Once `true` it stays until the next change. Under a transport at another rate than the graph's it is `true`.
- A loaded clip that follows the speed is always ready. Before, a move or a new config made `is_ready` `false` until a block had rendered.
- A streamed clip that keeps its pitch, and that starts far after where a stopped song stands, is ready. Before, it was never ready. A clip that keeps its pitch also now reads what its priming needs long before it sounds.
- A clip that keeps its pitch is ready after a slower tempo has run its audio out past where it was primed. Before, it was never ready.
- A clip that keeps its pitch, inside a loop too short to prime its vocoder for (about 80 ms at the default settings), is ready. Before, `is_ready` stayed `false` until the loop was taken off, though the clip sounded. The sound is the same.
- **Breaking:** two `ClipSound`s of the same audio under different names are no longer equal. `ClipControls::set_changes` of a sound that was only renamed changed nothing, so `sound` kept the old name, and a program that saved it saved the wrong one. It takes the new name now, as `set_sound` did already, with no fade and no new node. A new name that comes alone is taken whatever the tempo. The errors of a streamed sound use it, after `set_sound` too. To ask whether two sounds are the same audio, give clones of both the same name before `==`.
- `ClipConfig` saves and loads with the `serde` feature. What `Clip::new` refuses of a config, it refuses of one that was read back.
- **Breaking:** the sound is not a part of `ClipConfig`, which is no longer generic. `ClipConfig::new(start)` takes the start alone, and `Clip::new(transport, sound, config)` takes the sound beside it. `ClipConfig::sound` is gone.
- **Breaking:** `ClipControls::config` returns where and how the clip plays, and `ClipControls::sound` what it plays. `set` keeps the sound; `set_sound(sound, config)` gives another one, with its config, in one step. `sound_and_config` reads both at once.
- **Breaking:** `set_changes` takes and gives back `(ClipSound, ClipConfig)` pairs. `check_changes` says what it would answer, without doing it.
- **Breaking:** `ClipConfig::apply_changes` is gone: `ClipControls::set_changes` does the same to what a clip has.
- A clip whose start or time map is very far out, such as 1e15 beats before the song, no longer overflows on the audio thread: it panicked there in a debug build, and with a kept pitch in a release build too.
