//! A plugin bound to an ARA document before it is handed over, with the ARA test plugin of `tutti-plugin-formats`.
//!
//! That plugin has no audio ports, no parameters and no state, so what these cases see is that no block of it is lost,
//! and that the bound instance stays: its editor view answers for as long as that instance is alive.

use std::time::{Duration, Instant};

use libtest_mimic::Trial;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_plugin::tutti_buffers::ChannelCount;
use tutti_nodes_plugin::tutti_plugin::ara::{
    AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader,
    AudioSourceId, AudioSourceProperties, DocumentProperties, Error as AraError,
    ErrorKind as AraErrorKind, Generation, HostServices, MusicalContextId,
    MusicalContextProperties, PersistentId, PlaybackRegionId, PlaybackRegionProperties, ReadError,
    ReaderFormat, RegionSequenceId, RegionSequenceProperties, Roles, TimeRange, ViewSelection,
};
use tutti_nodes_plugin::tutti_plugin::server::Reply;
use tutti_nodes_plugin::tutti_plugin::{ErrorKind, Format, Host, in_process, server};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::tutti_units::{Bpm, Frame, SampleRate, Samples, Seconds};
use tutti_nodes_plugin::{
    HostedConfig, HostedPlugin, InProcess, PluginNodeConfig, TransportPublisher,
};

use crate::app::{App, Hosting, LIMIT, Main};

const SOURCE: AudioSourceId = AudioSourceId::new(1);
const MODIFICATION: AudioModificationId = AudioModificationId::new(1);
const CONTEXT: MusicalContextId = MusicalContextId::new(1);
const SEQUENCE: RegionSequenceId = RegionSequenceId::new(1);
const REGION: PlaybackRegionId = PlaybackRegionId::new(1);
const BLOCK: usize = 64;

pub(crate) fn trials(app: &App) -> Vec<Trial> {
    let hostings = Hosting::all().filter(|hosting| hosting.format != Format::Au);
    hostings
        .flat_map(|hosting| {
            let restart = app.clone();
            let other = app.clone();
            [
                Trial::test(
                    format!("ara::a_bound_plugin_plays_and_stays_bound::{hosting}"),
                    move || {
                        a_bound_plugin_plays_and_stays_bound(&restart, hosting);
                        Ok(())
                    },
                ),
                Trial::test(
                    format!("ara::a_plugin_handed_over_is_not_loaded_again::{hosting}"),
                    move || {
                        a_plugin_handed_over_is_not_loaded_again(&other, hosting);
                        Ok(())
                    },
                ),
            ]
        })
        .collect()
}

/// The app's audio, which nothing here reads.
struct NoAudio;

impl AudioAccess for NoAudio {
    fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
        Err(ReadError::new("these cases read no audio"))
    }
}

/// What a call of an edit answers: a server's edit collects the errors, one in this process answers each.
trait Check {
    fn check(self);
}

impl Check for () {
    fn check(self) {}
}

impl<T> Check for Result<T, AraError> {
    fn check(self) {
        self.expect("the plugin takes the change");
    }
}

/// The objects of the song, in an edit of either hosting: the two have the same names.
macro_rules! song {
    ($edit:ident) => {
        $edit
            .create_musical_context(CONTEXT, &MusicalContextProperties::new())
            .check();
        $edit
            .create_region_sequence(SEQUENCE, &RegionSequenceProperties::new(CONTEXT))
            .check();
        $edit
            .create_audio_source(
                SOURCE,
                &AudioSourceProperties::new(
                    PersistentId::new("source").expect("an id"),
                    Samples::new(48_000),
                    SampleRate::HZ_48000,
                    ChannelCount::STEREO,
                ),
            )
            .check();
        $edit
            .create_audio_modification(
                MODIFICATION,
                SOURCE,
                &AudioModificationProperties::new(
                    PersistentId::new("modification").expect("an id"),
                ),
            )
            .check();
        let second = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
        $edit
            .create_playback_region(
                REGION,
                MODIFICATION,
                &PlaybackRegionProperties::new(
                    SEQUENCE,
                    TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
                    second,
                ),
            )
            .check();
    };
}

macro_rules! take_song_apart {
    ($edit:ident) => {
        $edit.destroy_playback_region(REGION).check();
        $edit.destroy_audio_modification(MODIFICATION).check();
        $edit.destroy_audio_source(SOURCE).check();
        $edit.destroy_region_sequence(SEQUENCE).check();
        $edit.destroy_musical_context(CONTEXT).check();
    };
}

/// The document and the binding of one plugin, on the main thread.
enum Song {
    InProcess {
        bound: tutti_nodes_plugin::tutti_plugin::ara::ExtensionInstance,
        document: tutti_nodes_plugin::tutti_plugin::ara::DocumentController,
        initialized: tutti_nodes_plugin::tutti_plugin::ara::Initialized,
    },
    InServer {
        bound: server::ara::ExtensionInstance,
        document: server::ara::DocumentController,
        initialized: server::ara::Initialized,
    },
}

/// Waits for an answer of a server's ARA call.
fn answer<T, E: std::fmt::Display>(mut reply: Reply<T, E>) -> T {
    reply
        .recv_timeout(LIMIT)
        .unwrap_or_else(|error| panic!("{error}"))
}

/// Loads the ARA test plugin, binds it to a new document with one region, and hands it over. Returns the plugin's
/// number.
fn hand_over_a_bound_plugin(main: &mut Main, hosting: Hosting) -> usize {
    let source = main.ara_source(hosting.format);
    let host = Host::new("tutti-nodes-plugin", "1");
    let config = HostedConfig::new(&RenderConfig::default());
    let roles = Roles::PLAYBACK_RENDERER | Roles::EDITOR_VIEW;
    let services = HostServices::builder(NoAudio).build();
    let properties = DocumentProperties::new().with_name("song");
    let (id, song) = if hosting.in_server {
        let loading = main.shared_server().load(source, &host);
        let (mut plugin, reports) = answer(loading);
        let factory = answer(plugin.ara_factory()).expect("the test plugin has ARA");
        let initialized = answer(factory.initialize(Generation::V2_3Final, AssertMode::Count));
        let mut document = answer(initialized.create_controller(services, &properties));
        let mut edit = document.edit();
        song!(edit);
        let outcome = answer(edit.finish());
        assert!(outcome.is_ok(), "{:?}", outcome.errors);
        let mut bound = answer(plugin.bind_ara(&document, roles, roles));
        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("the role");
        answer(renderer.add_region(REGION));
        let mut handed =
            HostedPlugin::<f32>::from_plugin(plugin, reports, config, &main.work.queue);
        let (plugin, events) = handed.recv_timeout(LIMIT).expect("it is activated");
        let id = main.add_in_server(plugin, events);
        let song = Song::InServer {
            bound,
            document,
            initialized,
        };
        (id, song)
    } else {
        let marker = main.marker;
        let mut plugin = crate::au::answer(&mut in_process::Plugin::load(source, &host, marker));
        let factory = plugin.ara_factory(marker).expect("a factory");
        let initialized = factory
            .expect("the test plugin has ARA")
            .initialize(marker, Generation::V2_3Final, AssertMode::Count)
            .expect("ARA starts");
        let mut document = initialized
            .create_controller(marker, services, &properties)
            .expect("a document");
        let mut edit = document.edit().expect("an edit");
        song!(edit);
        edit.finish();
        let mut bound = plugin.bind_ara(&document, roles, roles).expect("it binds");
        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("the role");
        renderer.add_region(REGION).expect("the region is added");
        let mut handed = HostedPlugin::<f32, InProcess>::from_plugin_in_process(plugin, config);
        let id = main.add_in_process(handed.try_recv().expect("it is activated at once"));
        let song = Song::InProcess {
            bound,
            document,
            initialized,
        };
        (id, song)
    };
    main.kept.insert(id, Box::new(song));
    id
}

/// Tells the bound instance's editor view something: only a live instance takes it.
fn tell_the_view(app: &App, plugin: usize) -> Result<(), AraErrorKind> {
    app.on_main(move |main| {
        let song = main.kept.get_mut(&plugin).expect("a song");
        let selection = ViewSelection::new();
        match song.downcast_mut::<Song>().expect("a song") {
            Song::InProcess { bound, .. } => {
                let mut view = bound.editor_view().expect("the role");
                view.notify_selection(&selection).map_err(|e| e.kind())
            }
            Song::InServer { bound, .. } => {
                let mut view = bound.editor_view().expect("the role");
                let mut reply = view.notify_selection(&selection);
                match reply.recv_timeout(LIMIT) {
                    Ok(()) => Ok(()),
                    Err(server::RecvTimeoutError::Failed(error)) => Err(error.kind()),
                    Err(error) => panic!("no answer: {error}"),
                }
            }
        }
    })
}

/// Ends the document of a plugin that is dropped.
fn take_apart(app: &App, plugin: usize) {
    app.on_main(move |main| {
        let marker = main.marker;
        let song = main.kept.remove(&plugin).expect("a song");
        match *song.downcast::<Song>().expect("a song") {
            Song::InProcess {
                bound,
                mut document,
                initialized,
            } => {
                drop(bound);
                let mut edit = document.edit().expect("an edit");
                take_song_apart!(edit);
                edit.finish();
                let closed = document.close(marker);
                assert!(closed.is_ok(), "nothing uses the document: {closed:?}");
                let panicked = initialized.close(marker).expect("nothing uses it");
                assert!(panicked.is_none(), "{panicked:?}");
            }
            Song::InServer {
                bound,
                mut document,
                initialized,
            } => {
                drop(bound);
                let mut edit = document.edit();
                take_song_apart!(edit);
                let outcome = answer(edit.finish());
                assert!(outcome.is_ok(), "{:?}", outcome.errors);
                let mut closing = document.close();
                let closed = closing.recv_timeout(LIMIT);
                assert!(closed.is_ok(), "nothing uses the document: {closed:?}");
                let panicked = answer(initialized.close());
                assert!(panicked.is_none(), "{panicked:?}");
            }
        }
    });
}

/// Runs some blocks of a new node of the plugin: none of them may be lost.
fn play(app: &App, plugin: usize) {
    let transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        SampleRate::HZ_48000,
        RenderConfig::default().max_block().samples(),
    ));
    let config = PluginNodeConfig::new(&transport).with_block_limit(LIMIT);
    let (mut node, _) = app.node::<f32>(plugin, config).expect("a node");
    let losses = app.losses(plugin);
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("it prepares");
    for block in 0..20 {
        let output = OutputFrame::new(
            Frame::new(block * BLOCK as u64),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(BLOCK), output)
            .expect("the block runs");
        assert_eq!(rig.panic_message(), None);
    }
    assert_eq!(losses.blocks.get().total(), 0);
}

fn a_bound_plugin_plays_and_stays_bound(app: &App, hosting: Hosting) {
    let plugin = app.on_main(move |main| hand_over_a_bound_plugin(main, hosting));
    play(app, plugin);
    assert_eq!(tell_the_view(app, plugin), Ok(()));

    // Deactivated and activated again: the same instance, and so still bound.
    let layout = app.activation(plugin).layout().clone();
    app.set_layout(plugin, layout)
        .expect("it is activated again");
    play(app, plugin);
    assert_eq!(tell_the_view(app, plugin), Ok(()));

    drop_and_wait_until_closed(app, hosting, plugin);
    take_apart(app, plugin);
}

fn a_plugin_handed_over_is_not_loaded_again(app: &App, hosting: Hosting) {
    let plugin = app.on_main(move |main| hand_over_a_bound_plugin(main, hosting));
    let (reload, clone) = app.load_again(plugin);
    assert_eq!(reload, Err(ErrorKind::Unsupported));
    assert_eq!(clone, Err(ErrorKind::Unsupported));
    // The plugin is as before.
    play(app, plugin);
    assert_eq!(tell_the_view(app, plugin), Ok(()));
    drop_and_wait_until_closed(app, hosting, plugin);
    take_apart(app, plugin);
}

/// Drops the plugin and sees its instance gone: in this process at once, and in a server a moment
/// later, once the server's audio thread has let go of it. Until then the document is in use.
fn drop_and_wait_until_closed(app: &App, hosting: Hosting, plugin: usize) {
    app.drop_plugin(plugin);
    let started = Instant::now();
    while hosting.in_server && tell_the_view(app, plugin).is_ok() && started.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(tell_the_view(app, plugin), Err(AraErrorKind::Gone));
}
