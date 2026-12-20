import 'dart:async';

import 'package:flutter/material.dart';

import '../src/app_state.dart';
import '../src/models.dart';
import 'pages.dart';
import 'widgets.dart';

/// Search the phone's library as you type; "Search online" asks the PC to look songs up
/// (Deezer), and chosen songs are downloaded by the PC and put in a playlist.
class SearchPage extends StatefulWidget {
  const SearchPage({super.key});
  @override
  State<SearchPage> createState() => _SearchPageState();
}

class _SearchPageState extends State<SearchPage> {
  final ctl = TextEditingController();
  String q = '';
  List<Map<String, dynamic>>? online;
  bool searching = false;
  String error = '';
  final Set<String> picked = {};

  @override
  Widget build(BuildContext context) {
    final words = searchFold(q).split(RegExp(r'\s+')).where((w) => w.isNotEmpty).toList();
    bool hit(String s) {
      final f = searchFold(s);
      return words.every(f.contains);
    }
    final songs = words.isEmpty ? <Track>[] : sortedSongs(store.tracks.where((t) => hit('${t.title} ${t.artist} ${t.album}')));
    final albums = words.isEmpty ? <Album>[] : albumsOf(songs).where((a) => hit('${a.name} ${a.artist}')).toList();
    final artists = words.isEmpty
        ? <String>[]
        : (store.tracks.map((t) => t.albumArtist).toSet().where(hit).toList()..sort(compareText));

    return Scaffold(
      appBar: AppBar(
        title: TextField(
          controller: ctl,
          decoration: const InputDecoration(hintText: 'Songs, artists, albums', border: InputBorder.none),
          textInputAction: TextInputAction.search,
          onChanged: (v) => setState(() {
            q = v;
            online = null;
            picked.clear();
          }),
          onSubmitted: (_) => _searchOnline(),
        ),
        actions: [
          if (q.isNotEmpty)
            IconButton(
                icon: const Icon(Icons.clear),
                onPressed: () => setState(() {
                      ctl.clear();
                      q = '';
                      online = null;
                      picked.clear();
                    })),
          IconButton(
              tooltip: 'Downloads on the PC',
              icon: const Icon(Icons.download),
              onPressed: () => Navigator.push(context, MaterialPageRoute(builder: (_) => const PcDownloadsPage()))),
        ],
      ),
      floatingActionButton: picked.isEmpty
          ? null
          : FloatingActionButton.extended(
              onPressed: _download, icon: const Icon(Icons.download), label: Text('Download ${picked.length}')),
      body: q.isEmpty
          ? const _Hint()
          : StreamBuilder(
              stream: audio.player.sequenceStateStream,
              builder: (context, _) => ListView(children: [
                ListTile(
                  leading: const CircleAvatar(child: Icon(Icons.travel_explore)),
                  title: Text('Search online for "$q"'),
                  subtitle: const Text('Songs you don\'t have yet. Your PC downloads them.'),
                  trailing: searching ? const SizedBox(width: 24, height: 24, child: CircularProgressIndicator(strokeWidth: 2)) : null,
                  onTap: searching ? null : _searchOnline,
                ),
                if (error.isNotEmpty)
                  Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      child: Text(error, style: TextStyle(color: Theme.of(context).colorScheme.error))),
                if (online != null) ...[
                  _head(context, 'Online'),
                  if (online!.isEmpty) const ListTile(title: Text('Nothing found')),
                  for (final r in online!) _onlineTile(r),
                ],
                if (artists.isNotEmpty) _head(context, 'Artists'),
                for (final a in artists.take(5))
                  ListTile(
                    leading: const CircleAvatar(child: Icon(Icons.person)),
                    title: Text(a),
                    onTap: () => Navigator.push(context, MaterialPageRoute(builder: (_) => ArtistPage(a))),
                  ),
                if (albums.isNotEmpty) _head(context, 'Albums'),
                for (final a in albums.take(5))
                  ListTile(
                    leading: CoverArt(a.tracks.first),
                    title: Text(a.name),
                    subtitle: Text(a.artist),
                    onTap: () => Navigator.push(context, MaterialPageRoute(builder: (_) => AlbumPage(a.key))),
                  ),
                if (songs.isNotEmpty) _head(context, 'Songs on this phone'),
                for (var i = 0; i < songs.length && i < 100; i++)
                  TrackTile(songs[i], onTap: () => audio.playTracks(songs, index: i)),
                const SizedBox(height: 80),
              ]),
            ),
    );
  }

  Widget _head(BuildContext context, String t) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
        child: Text(t, style: Theme.of(context).textTheme.titleSmall?.copyWith(color: Theme.of(context).colorScheme.primary)),
      );

  Widget _onlineTile(Map<String, dynamic> r) {
    final key = r['key'] as String;
    final owned = r['owned'] == true;
    final cover = (r['cover'] ?? '') as String;
    return CheckboxListTile(
      value: owned || picked.contains(key),
      onChanged: owned ? null : (v) => setState(() => v == true ? picked.add(key) : picked.remove(key)),
      secondary: ClipRRect(
        borderRadius: BorderRadius.circular(6),
        child: SizedBox(
          width: 48,
          height: 48,
          child: cover.isEmpty
              ? const Icon(Icons.music_note)
              : Image.network(cover, fit: BoxFit.cover, errorBuilder: (_, _, _) => const Icon(Icons.music_note)),
        ),
      ),
      title: Text('${r['title']}', maxLines: 1, overflow: TextOverflow.ellipsis),
      subtitle: Text(
        owned
            ? '${r['artist']} · already in your library'
            : '${r['artist']} · ${r['album']} · ${formatDuration(((r['duration'] ?? 0) as num).toDouble())}',
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
    );
  }

  Future<void> _searchOnline() async {
    final c = store.client;
    if (q.trim().isEmpty) return;
    if (c == null) {
      setState(() => error = 'Pair with your PC first (Sync tab).');
      return;
    }
    setState(() {
      searching = true;
      error = '';
    });
    try {
      final r = await c.search(q.trim());
      if (mounted) setState(() => online = r);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => searching = false);
    }
  }

  Future<void> _download() async {
    final c = store.client;
    if (c == null) return;
    // where should they go?
    final mixes = store.playlists.where((p) => p.mix).toList();
    final choice = await showModalBottomSheet<String>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: ListView(shrinkWrap: true, children: [
          const ListTile(title: Text('Put the songs in a playlist?')),
          ListTile(leading: const Icon(Icons.library_music), title: const Text('Just the library'), onTap: () => Navigator.pop(ctx, '-')),
          ListTile(leading: const Icon(Icons.add), title: const Text('New playlist'), onTap: () => Navigator.pop(ctx, '+')),
          for (final m in mixes)
            ListTile(leading: const Icon(Icons.queue_music), title: Text(m.name), onTap: () => Navigator.pop(ctx, m.id)),
        ]),
      ),
    );
    if (choice == null || !mounted) return;
    var mix = '', newMix = '';
    if (choice == '+') {
      final name = await askName(context, 'New playlist');
      if (name == null || name.isEmpty) return;
      newMix = name;
    } else if (choice != '-') {
      mix = choice;
    }
    try {
      await c.download(picked.toList(), mix: mix, newMix: newMix);
      // the PC made the playlist: show it right away
      if (newMix.isNotEmpty) await store.sync(catalogOnly: true).catchError((_) => '');
      if (!mounted) return;
      setState(() {
        for (final r in online ?? <Map<String, dynamic>>[]) {
          if (picked.contains(r['key'])) r['owned'] = true;
        }
        picked.clear();
      });
      snack(context, 'Your PC is downloading them. Sync when they\'re done.');
    } catch (e) {
      if (mounted) snack(context, 'Couldn\'t start the download: $e');
    }
  }
}

class _Hint extends StatelessWidget {
  const _Hint();
  @override
  Widget build(BuildContext context) => const Center(
        child: Padding(
          padding: EdgeInsets.all(32),
          child: Text('Search your music, or find new songs online and have your PC download them into a playlist.',
              textAlign: TextAlign.center),
        ),
      );
}

/// Progress of downloads the phone asked the PC for.
class PcDownloadsPage extends StatefulWidget {
  const PcDownloadsPage({super.key});
  @override
  State<PcDownloadsPage> createState() => _PcDownloadsPageState();
}

class _PcDownloadsPageState extends State<PcDownloadsPage> {
  List<Map<String, dynamic>>? jobs;
  String error = '';
  Timer? timer;

  @override
  void initState() {
    super.initState();
    _load();
    timer = Timer.periodic(const Duration(seconds: 3), (_) => _load());
  }

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final c = store.client;
    if (c == null) return;
    try {
      final j = await c.jobs();
      if (mounted) setState(() => (jobs = j, error = ''));
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final items = [
      for (final j in jobs ?? <Map<String, dynamic>>[]) ...((j['items'] as List).cast<Map<String, dynamic>>())
    ];
    final done = items.where((i) => i['status'] == 'Done' || i['status'] == 'Skipped').length;
    return Scaffold(
      appBar: AppBar(title: const Text('Downloads on the PC')),
      floatingActionButton: done > 0
          ? FloatingActionButton.extended(
              onPressed: store.syncing
                  ? null
                  : () async {
                      try {
                        final r = await store.sync();
                        if (context.mounted) snack(context, r);
                      } catch (e) {
                        if (context.mounted) snack(context, '$e');
                      }
                    },
              icon: const Icon(Icons.sync),
              label: const Text('Sync now'))
          : null,
      body: jobs == null
          ? Center(child: error.isEmpty ? const CircularProgressIndicator() : Text(error))
          : items.isEmpty
              ? const Center(child: Text('Nothing asked for from this phone yet.'))
              : ListView(children: [
                  if (error.isNotEmpty) ListTile(title: Text(error)),
                  for (final i in items)
                    ListTile(
                      leading: _statusIcon(context, '${i['status']}'),
                      title: Text('${i['title']}', maxLines: 1, overflow: TextOverflow.ellipsis),
                      subtitle: Text(
                          '${i['artist']} · ${i['status']}${(i['message'] ?? '').toString().isEmpty ? '' : ' · ${i['message']}'}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis),
                      trailing: i['status'] == 'Downloading'
                          ? SizedBox(
                              width: 40,
                              child: LinearProgressIndicator(value: ((i['progress'] ?? 0) as num).toDouble()))
                          : null,
                    ),
                  const SizedBox(height: 80),
                ]),
    );
  }

  Widget _statusIcon(BuildContext context, String s) {
    final scheme = Theme.of(context).colorScheme;
    switch (s) {
      case 'Done':
      case 'Skipped':
        return Icon(Icons.check_circle, color: scheme.primary);
      case 'Failed':
      case 'Cancelled':
        return Icon(Icons.error, color: scheme.error);
      default:
        return const Icon(Icons.hourglass_top);
    }
  }
}
