import 'package:flutter/material.dart';

import '../src/app_state.dart';
import '../src/models.dart';
import 'pages.dart';

class CoverArt extends StatelessWidget {
  final Track? track;
  final double size;
  final double radius;
  const CoverArt(this.track, {super.key, this.size = 48, this.radius = 6});

  @override
  Widget build(BuildContext context) {
    final f = track == null ? null : store.coverFor(track!);
    final scheme = Theme.of(context).colorScheme;
    return ClipRRect(
      borderRadius: BorderRadius.circular(radius),
      child: SizedBox(
        width: size,
        height: size,
        child: f != null
            ? Image.file(f, fit: BoxFit.cover, cacheWidth: (size * 2.5).round(), gaplessPlayback: true,
                errorBuilder: (_, _, _) => _blank(scheme))
            : _blank(scheme),
      ),
    );
  }

  Widget _blank(ColorScheme s) => Container(
        color: s.surfaceContainerHighest,
        child: Icon(Icons.music_note, color: s.onSurfaceVariant, size: size * 0.45),
      );
}

void snack(BuildContext context, String text) =>
    ScaffoldMessenger.of(context)..hideCurrentSnackBar()..showSnackBar(SnackBar(content: Text(text)));

class TrackTile extends StatelessWidget {
  final Track track;
  final VoidCallback onTap;
  final bool showCover;
  final Widget? leading;
  final String? mixId; // set inside a private playlist: menu offers "Remove from playlist"
  const TrackTile(this.track, {super.key, required this.onTap, this.showCover = true, this.leading, this.mixId});

  @override
  Widget build(BuildContext context) {
    final playing = audio.current?.id == track.id;
    final color = playing ? Theme.of(context).colorScheme.primary : null;
    return ListTile(
      leading: leading ?? (showCover ? CoverArt(track) : null),
      title: Text(track.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(color: color)),
      subtitle: Text(
          [track.artist, if (track.album.isNotEmpty) track.album].join(' · '),
          maxLines: 1,
          overflow: TextOverflow.ellipsis),
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        if (track.starred > 0) Icon(Icons.star, size: 16, color: Theme.of(context).colorScheme.tertiary),
        IconButton(icon: const Icon(Icons.more_vert), onPressed: () => showTrackMenu(context, track, mixId: mixId)),
      ]),
      onTap: onTap,
      onLongPress: () => showTrackMenu(context, track, mixId: mixId),
    );
  }
}

Future<void> showTrackMenu(BuildContext context, Track t, {String? mixId}) {
  return showModalBottomSheet(
    context: context,
    showDragHandle: true,
    builder: (ctx) => SafeArea(
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        ListTile(
          leading: CoverArt(t),
          title: Text(t.title, maxLines: 1, overflow: TextOverflow.ellipsis),
          subtitle: Text('${t.artist} · ${t.quality} · ${t.plays} plays'),
        ),
        const Divider(height: 1),
        ListTile(
            leading: const Icon(Icons.playlist_play),
            title: const Text('Play next'),
            onTap: () {
              Navigator.pop(ctx);
              audio.playNext(t);
              snack(context, 'Playing next');
            }),
        ListTile(
            leading: const Icon(Icons.queue_music),
            title: const Text('Add to queue'),
            onTap: () {
              Navigator.pop(ctx);
              audio.addToQueue(t);
              snack(context, 'Added to queue');
            }),
        ListTile(
            leading: Icon(t.starred > 0 ? Icons.star : Icons.star_border),
            title: Text(t.starred > 0 ? 'Unstar' : 'Star'),
            onTap: () {
              Navigator.pop(ctx);
              store.toggleStar(t);
            }),
        ListTile(
            leading: const Icon(Icons.playlist_add),
            title: const Text('Add to playlist'),
            onTap: () {
              Navigator.pop(ctx);
              addToPlaylist(context, [t.id]);
            }),
        if (mixId != null)
          ListTile(
              leading: const Icon(Icons.playlist_remove),
              title: const Text('Remove from this playlist'),
              onTap: () async {
                Navigator.pop(ctx);
                final p = store.playlists.firstWhere((p) => p.id == mixId);
                await editMixes(context, 'tracks', mixId, p.tracks.where((id) => id != t.id).toList());
              }),
        ListTile(
            leading: const Icon(Icons.album),
            title: const Text('Go to album'),
            onTap: () {
              Navigator.pop(ctx);
              Navigator.push(context, MaterialPageRoute(builder: (_) => AlbumPage(t.albumKey)));
            }),
        ListTile(
            leading: const Icon(Icons.person),
            title: const Text('Go to artist'),
            onTap: () {
              Navigator.pop(ctx);
              Navigator.push(context, MaterialPageRoute(builder: (_) => ArtistPage(t.albumArtist)));
            }),
      ]),
    ),
  );
}

/// Private playlists live on the PC (so the PC app and the phone show the same ones):
/// edits go to the PC right away and need it to be reachable.
Future<bool> editMixes(BuildContext context, String action, String? id, Object? value) async {
  final c = store.client;
  if (c == null) {
    snack(context, 'Pair with your PC first.');
    return false;
  }
  try {
    store.applyMixes(await c.editMix(action, id, value));
    return true;
  } catch (e) {
    if (context.mounted) snack(context, 'Couldn\'t change the playlist: $e');
    return false;
  }
}

Future<String?> askName(BuildContext context, String title, {String initial = ''}) {
  final ctl = TextEditingController(text: initial);
  return showDialog<String>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: TextField(
          controller: ctl,
          autofocus: true,
          decoration: const InputDecoration(hintText: 'Playlist name'),
          onSubmitted: (v) => Navigator.pop(ctx, v.trim())),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(ctx, ctl.text.trim()), child: const Text('OK')),
      ],
    ),
  );
}

Future<void> addToPlaylist(BuildContext context, List<String> ids) async {
  final mixes = store.playlists.where((p) => p.mix).toList();
  final choice = await showModalBottomSheet<String>(
    context: context,
    showDragHandle: true,
    builder: (ctx) => SafeArea(
      child: ListView(shrinkWrap: true, children: [
        ListTile(leading: const Icon(Icons.add), title: const Text('New playlist'), onTap: () => Navigator.pop(ctx, '')),
        for (final m in mixes)
          ListTile(
              leading: const Icon(Icons.queue_music),
              title: Text(m.name),
              subtitle: Text('${m.tracks.length} songs'),
              onTap: () => Navigator.pop(ctx, m.id)),
      ]),
    ),
  );
  if (choice == null || !context.mounted) return;
  var id = choice;
  if (id.isEmpty) {
    final name = await askName(context, 'New playlist');
    if (name == null || name.isEmpty || !context.mounted) return;
    final before = store.playlists.where((p) => p.mix).map((p) => p.id).toSet();
    if (!await editMixes(context, 'create', null, name)) return;
    id = store.playlists.firstWhere((p) => p.mix && !before.contains(p.id)).id;
  }
  final m = store.playlists.firstWhere((p) => p.id == id);
  if (!context.mounted) return;
  if (await editMixes(context, 'tracks', id, [...m.tracks, ...ids.where((x) => !m.tracks.contains(x))]) && context.mounted) {
    snack(context, 'Added to ${m.name}');
  }
}

/// Heading with play / shuffle buttons for a list of songs.
class PlayBar extends StatelessWidget {
  final List<Track> tracks;
  final String? info;
  const PlayBar(this.tracks, {super.key, this.info});

  @override
  Widget build(BuildContext context) {
    final secs = tracks.fold<double>(0, (s, t) => s + t.duration);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
      child: Row(children: [
        Expanded(
            child: Text(info ?? '${tracks.length} songs · ${formatDuration(secs)}',
                style: Theme.of(context).textTheme.bodySmall)),
        IconButton.filledTonal(
            onPressed: tracks.isEmpty ? null : () => audio.playTracks(tracks, shuffle: true),
            icon: const Icon(Icons.shuffle)),
        const SizedBox(width: 8),
        IconButton.filled(
            onPressed: tracks.isEmpty ? null : () => audio.playTracks(tracks), icon: const Icon(Icons.play_arrow)),
      ]),
    );
  }
}
