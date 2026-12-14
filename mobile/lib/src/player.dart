import 'dart:async';
import 'dart:math';

import 'package:audio_session/audio_session.dart';
import 'package:just_audio/just_audio.dart';
import 'package:just_audio_background/just_audio_background.dart';

import 'models.dart';
import 'store.dart';

/// Plays songs from the phone. Lock screen, notification, headphone and car controls come from
/// just_audio_background. Volume levelling uses each song's ReplayGain (only ever turns down).
class PlayerService {
  final LibraryStore store;
  final AudioPlayer player = AudioPlayer();
  String? _countedFor; // play already recorded for this playback of the current song
  String? _currentId;
  Timer? _sessionTimer;

  PlayerService(this.store);

  Future<void> init() async {
    final session = await AudioSession.instance;
    await session.configure(const AudioSessionConfiguration.music());
    player.sequenceStateStream.listen((s) => _onSong(s.currentSource));
    player.positionStream.listen(_onPosition);
    player.playerStateStream.listen((s) {
      if (s.processingState == ProcessingState.completed) _countedFor = null;
    });
    store.addListener(_applyGain);
    await _restore();
  }

  Track? trackOf(IndexedAudioSource? s) {
    final tag = s?.tag;
    return tag is MediaItem ? store.catalog[tag.id] : null;
  }

  Track? get current => trackOf(player.sequenceState.currentSource);

  List<Track> get queue => [
        for (final s in player.sequenceState.effectiveSequence)
          if (trackOf(s) != null) trackOf(s)!
      ];

  AudioSource _source(Track t) {
    final cover = store.coverFor(t);
    return AudioSource.file(store.fileFor(t).path,
        tag: MediaItem(
          id: t.id,
          title: t.title,
          artist: t.artist,
          album: t.album,
          duration: Duration(milliseconds: (t.duration * 1000).round()),
          artUri: cover == null ? null : Uri.file(cover.path),
        ));
  }

  Future<void> playTracks(List<Track> tracks, {int index = 0, bool shuffle = false}) async {
    tracks = tracks.where((t) => store.isOnPhone(t.id)).toList();
    if (tracks.isEmpty) return;
    if (shuffle) index = Random().nextInt(tracks.length);
    await player.setShuffleModeEnabled(false);
    await player.setAudioSources([for (final t in tracks) _source(t)], initialIndex: index.clamp(0, tracks.length - 1));
    if (shuffle) {
      await player.shuffle();
      await player.setShuffleModeEnabled(true);
    }
    _countedFor = null;
    unawaited(player.play());
    _saveSession();
  }

  Future<void> playNext(Track t) async {
    if (player.sequence.isEmpty) return playTracks([t]);
    final i = (player.currentIndex ?? -1) + 1;
    await player.insertAudioSource(i, _source(t));
    _saveSession();
  }

  Future<void> addToQueue(Track t) async {
    if (player.sequence.isEmpty) return playTracks([t]);
    await player.addAudioSource(_source(t));
    _saveSession();
  }

  Future<void> removeAt(int effectiveIndex) async {
    final s = player.sequenceState;
    final real = s.shuffleModeEnabled ? s.shuffleIndices[effectiveIndex] : effectiveIndex;
    await player.removeAudioSourceAt(real);
    _saveSession();
  }

  Future<void> move(int from, int to) async {
    if (player.shuffleModeEnabled) return; // order is the shuffle's; moving is only for the plain order
    await player.moveAudioSource(from, to);
    _saveSession();
  }

  Future<void> jumpTo(int effectiveIndex) async {
    final s = player.sequenceState;
    final real = s.shuffleModeEnabled ? s.shuffleIndices[effectiveIndex] : effectiveIndex;
    await player.seek(Duration.zero, index: real);
    if (!player.playing) unawaited(player.play());
  }

  Future<void> toggleShuffle() async {
    final on = !player.shuffleModeEnabled;
    if (on) await player.shuffle();
    await player.setShuffleModeEnabled(on);
    _saveSession();
  }

  Future<void> cycleRepeat() async {
    const order = [LoopMode.off, LoopMode.all, LoopMode.one];
    await player.setLoopMode(order[(order.indexOf(player.loopMode) + 1) % 3]);
    _saveSession();
  }

  void _onSong(IndexedAudioSource? s) {
    final t = trackOf(s);
    if (t?.id != _currentId) {
      _currentId = t?.id;
      _countedFor = null;
      _saveSession();
    }
    _applyGain();
  }

  void _applyGain() {
    final t = current;
    var v = 1.0;
    if (store.replayGain && t?.gain != null) {
      // turn loud songs down to the ReplayGain level; never boost (that would clip)
      v = min(1.0, pow(10, t!.gain! / 20).toDouble());
      if (t.peak != null && t.peak! > 0) v = min(v, 1 / t.peak!);
    }
    if ((player.volume - v).abs() > 0.001) player.setVolume(v);
  }

  void _onPosition(Duration p) {
    final t = current;
    if (t == null || _countedFor == t.id) return;
    // a play counts after half the song or 4 minutes, like Last.fm
    final need = min(t.duration / 2, 240.0);
    if (p.inMilliseconds / 1000 >= need && need > 0) {
      _countedFor = t.id;
      store.recordPlay(t);
    }
    _sessionTimer ??= Timer(const Duration(seconds: 15), () {
      _sessionTimer = null;
      _saveSession();
    });
  }

  void _saveSession() {
    final ids = [
      for (final s in player.sequence)
        if (s.tag is MediaItem) (s.tag as MediaItem).id
    ];
    store.setSession({
      'queue': ids,
      'index': player.currentIndex ?? 0,
      'position': player.position.inMilliseconds,
      'shuffle': player.shuffleModeEnabled,
      'repeat': player.loopMode.index,
    });
  }

  /// Put back the last queue (paused) when the app starts.
  Future<void> _restore() async {
    final s = store.session;
    final ids = ((s['queue'] as List?) ?? const []).whereType<String>().toList();
    final tracks = [
      for (final id in ids)
        if (store.isOnPhone(id) && store.catalog[id] != null) store.catalog[id]!
    ];
    if (tracks.isEmpty) return;
    final index = ((s['index'] as num?)?.toInt() ?? 0).clamp(0, tracks.length - 1);
    try {
      await player.setAudioSources([for (final t in tracks) _source(t)],
          initialIndex: index, initialPosition: Duration(milliseconds: (s['position'] as num?)?.toInt() ?? 0));
      await player.setLoopMode(LoopMode.values[((s['repeat'] as num?)?.toInt() ?? 0).clamp(0, 2)]);
      if (s['shuffle'] == true) await player.setShuffleModeEnabled(true);
    } catch (_) {}
  }
}
