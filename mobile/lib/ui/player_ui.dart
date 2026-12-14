import 'package:flutter/material.dart';
import 'package:just_audio/just_audio.dart';

import '../src/app_state.dart';
import '../src/models.dart';
import 'widgets.dart';

String _fmt(Duration d) => formatDuration(d.inMilliseconds / 1000);

class MiniPlayer extends StatelessWidget {
  const MiniPlayer({super.key});

  @override
  Widget build(BuildContext context) {
    return StreamBuilder<SequenceState>(
      stream: audio.player.sequenceStateStream,
      builder: (context, _) {
        final t = audio.current;
        if (t == null) return const SizedBox.shrink();
        final scheme = Theme.of(context).colorScheme;
        return Material(
          color: scheme.surfaceContainerHigh,
          child: InkWell(
            onTap: () => openNowPlaying(context),
            child: Column(mainAxisSize: MainAxisSize.min, children: [
              StreamBuilder<Duration>(
                stream: audio.player.positionStream,
                builder: (context, s) {
                  final d = audio.player.duration?.inMilliseconds ?? 0;
                  final p = s.data?.inMilliseconds ?? 0;
                  return LinearProgressIndicator(value: d > 0 ? (p / d).clamp(0, 1) : 0, minHeight: 2);
                },
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(8, 6, 4, 6),
                child: Row(children: [
                  Hero(tag: 'cover', child: CoverArt(t, size: 44)),
                  const SizedBox(width: 10),
                  Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(t.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600)),
                    Text(t.artist, maxLines: 1, overflow: TextOverflow.ellipsis, style: Theme.of(context).textTheme.bodySmall),
                  ])),
                  const _PlayPause(size: 32),
                  IconButton(icon: const Icon(Icons.skip_next), onPressed: () => audio.player.seekToNext()),
                ]),
              ),
            ]),
          ),
        );
      },
    );
  }
}

void openNowPlaying(BuildContext context) =>
    Navigator.of(context).push(MaterialPageRoute(fullscreenDialog: true, builder: (_) => const NowPlayingPage()));

class _PlayPause extends StatelessWidget {
  final double size;
  final bool filled;
  const _PlayPause({this.size = 40, this.filled = false});

  @override
  Widget build(BuildContext context) {
    return StreamBuilder<PlayerState>(
      stream: audio.player.playerStateStream,
      builder: (context, s) {
        final playing = s.data?.playing ?? false;
        final loading = s.data?.processingState == ProcessingState.loading || s.data?.processingState == ProcessingState.buffering;
        final icon = Icon(playing ? Icons.pause : Icons.play_arrow, size: size);
        final onPressed = loading ? null : (playing ? audio.player.pause : audio.player.play);
        return filled
            ? IconButton.filled(iconSize: size, padding: const EdgeInsets.all(14), onPressed: onPressed, icon: icon)
            : IconButton(onPressed: onPressed, icon: icon);
      },
    );
  }
}

class NowPlayingPage extends StatefulWidget {
  const NowPlayingPage({super.key});
  @override
  State<NowPlayingPage> createState() => _NowPlayingPageState();
}

class _NowPlayingPageState extends State<NowPlayingPage> {
  bool lyrics = false;
  double? dragging;

  @override
  Widget build(BuildContext context) {
    return StreamBuilder<SequenceState>(
      stream: audio.player.sequenceStateStream,
      builder: (context, _) {
        final t = audio.current;
        final scheme = Theme.of(context).colorScheme;
        if (t == null) {
          return Scaffold(appBar: AppBar(), body: const Center(child: Text('Nothing playing')));
        }
        return Scaffold(
          appBar: AppBar(
            leading: IconButton(icon: const Icon(Icons.keyboard_arrow_down), onPressed: () => Navigator.pop(context)),
            title: Text(t.album, style: Theme.of(context).textTheme.titleSmall),
            centerTitle: true,
            actions: [
              IconButton(
                  icon: const Icon(Icons.queue_music),
                  onPressed: () => Navigator.push(context, MaterialPageRoute(builder: (_) => const QueuePage()))),
              IconButton(icon: const Icon(Icons.more_vert), onPressed: () => showTrackMenu(context, t)),
            ],
          ),
          body: SafeArea(
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 24),
              child: Column(children: [
                Expanded(
                  child: Center(
                    child: lyrics
                        ? _Lyrics(t)
                        : LayoutBuilder(
                            builder: (context, c) => Hero(
                                tag: 'cover',
                                child: CoverArt(t, size: c.biggest.shortestSide.clamp(100, 420), radius: 14)),
                          ),
                  ),
                ),
                const SizedBox(height: 16),
                Row(children: [
                  Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(t.title,
                        maxLines: 2, overflow: TextOverflow.ellipsis, style: Theme.of(context).textTheme.headlineSmall),
                    Text(t.artist, maxLines: 1, overflow: TextOverflow.ellipsis,
                        style: Theme.of(context).textTheme.titleMedium?.copyWith(color: scheme.onSurfaceVariant)),
                  ])),
                  IconButton(
                    icon: Icon(t.starred > 0 ? Icons.star : Icons.star_border,
                        color: t.starred > 0 ? scheme.tertiary : null),
                    onPressed: () => setState(() => store.toggleStar(t)),
                  ),
                ]),
                StreamBuilder<Duration>(
                  stream: audio.player.positionStream,
                  builder: (context, s) {
                    final dur = audio.player.duration ?? Duration(milliseconds: (t.duration * 1000).round());
                    final max = dur.inMilliseconds.toDouble().clamp(1.0, double.infinity);
                    final pos = (dragging ?? (s.data?.inMilliseconds ?? 0).toDouble()).clamp(0.0, max);
                    return Column(children: [
                      Slider(
                        value: pos,
                        max: max,
                        onChanged: (v) => setState(() => dragging = v),
                        onChangeEnd: (v) {
                          audio.player.seek(Duration(milliseconds: v.round()));
                          setState(() => dragging = null);
                        },
                      ),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 24),
                        child: Row(mainAxisAlignment: MainAxisAlignment.spaceBetween, children: [
                          Text(_fmt(Duration(milliseconds: pos.round())), style: Theme.of(context).textTheme.bodySmall),
                          Text(t.quality, style: Theme.of(context).textTheme.bodySmall),
                          Text(_fmt(dur), style: Theme.of(context).textTheme.bodySmall),
                        ]),
                      ),
                    ]);
                  },
                ),
                const SizedBox(height: 8),
                Row(mainAxisAlignment: MainAxisAlignment.spaceEvenly, children: [
                  StreamBuilder<bool>(
                    stream: audio.player.shuffleModeEnabledStream,
                    builder: (context, s) => IconButton(
                      icon: Icon(Icons.shuffle, color: (s.data ?? false) ? scheme.primary : null),
                      onPressed: audio.toggleShuffle,
                    ),
                  ),
                  IconButton(iconSize: 36, icon: const Icon(Icons.skip_previous), onPressed: _previous),
                  const _PlayPause(size: 44, filled: true),
                  IconButton(iconSize: 36, icon: const Icon(Icons.skip_next), onPressed: () => audio.player.seekToNext()),
                  StreamBuilder<LoopMode>(
                    stream: audio.player.loopModeStream,
                    builder: (context, s) {
                      final m = s.data ?? LoopMode.off;
                      return IconButton(
                        icon: Icon(m == LoopMode.one ? Icons.repeat_one : Icons.repeat,
                            color: m == LoopMode.off ? null : scheme.primary),
                        onPressed: audio.cycleRepeat,
                      );
                    },
                  ),
                ]),
                Row(mainAxisAlignment: MainAxisAlignment.center, children: [
                  TextButton.icon(
                    onPressed: () => setState(() => lyrics = !lyrics),
                    icon: Icon(lyrics ? Icons.image : Icons.lyrics_outlined),
                    label: Text(lyrics ? 'Cover' : 'Lyrics'),
                  ),
                ]),
                const SizedBox(height: 8),
              ]),
            ),
          ),
        );
      },
    );
  }

  void _previous() {
    // like every player: restart the song unless it only just began
    if (audio.player.position > const Duration(seconds: 4) || !audio.player.hasPrevious) {
      audio.player.seek(Duration.zero);
    } else {
      audio.player.seekToPrevious();
    }
  }
}

class _Lyrics extends StatelessWidget {
  final Track track;
  const _Lyrics(this.track);

  @override
  Widget build(BuildContext context) {
    final f = store.lyricsFile(track);
    return FutureBuilder<String?>(
      future: f.exists().then((e) => e ? f.readAsString() : null),
      builder: (context, s) {
        final text = s.data;
        return SingleChildScrollView(
          padding: const EdgeInsets.symmetric(vertical: 16),
          child: Text(
            text == null || text.trim().isEmpty ? 'No lyrics for this song.' : text,
            textAlign: TextAlign.center,
            style: Theme.of(context).textTheme.titleMedium?.copyWith(height: 1.6),
          ),
        );
      },
    );
  }
}

class QueuePage extends StatelessWidget {
  const QueuePage({super.key});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Queue')),
      body: StreamBuilder<SequenceState>(
        stream: audio.player.sequenceStateStream,
        builder: (context, snap) {
          final s = snap.data ?? audio.player.sequenceState;
          final seq = s.effectiveSequence;
          final cur = s.currentSource;
          final canMove = !s.shuffleModeEnabled;
          return ReorderableListView.builder(
            buildDefaultDragHandles: canMove,
            itemCount: seq.length,
            onReorderItem: (from, to) => audio.move(from, to),
            itemBuilder: (context, i) {
              final t = audio.trackOf(seq[i]);
              final isCur = identical(seq[i], cur);
              return Dismissible(
                key: ValueKey(seq[i]),
                direction: isCur ? DismissDirection.none : DismissDirection.endToStart,
                background: Container(
                    color: Theme.of(context).colorScheme.errorContainer,
                    alignment: Alignment.centerRight,
                    padding: const EdgeInsets.only(right: 20),
                    child: const Icon(Icons.delete)),
                onDismissed: (_) => audio.removeAt(i),
                child: ListTile(
                  leading: CoverArt(t, size: 40),
                  title: Text(t?.title ?? '?',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                          color: isCur ? Theme.of(context).colorScheme.primary : null,
                          fontWeight: isCur ? FontWeight.bold : null)),
                  subtitle: Text(t?.artist ?? '', maxLines: 1, overflow: TextOverflow.ellipsis),
                  onTap: () => audio.jumpTo(i),
                ),
              );
            },
          );
        },
      ),
    );
  }
}
