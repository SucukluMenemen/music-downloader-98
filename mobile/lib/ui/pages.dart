import 'package:flutter/material.dart';

import '../src/app_state.dart';
import '../src/models.dart';
import 'widgets.dart';

int _cmp(String a, String b) => a.toLowerCase().compareTo(b.toLowerCase());

List<Track> sortedSongs(Iterable<Track> t) => t.toList()
  ..sort((a, b) {
    final c = _cmp(a.artist, b.artist);
    return c != 0 ? c : _cmp(a.title, b.title);
  });

List<Track> albumOrder(Iterable<Track> t) => t.toList()
  ..sort((a, b) {
    if (a.disc != b.disc) return a.disc.compareTo(b.disc);
    if (a.number != b.number) return a.number.compareTo(b.number);
    return _cmp(a.title, b.title);
  });

class Album {
  final String key;
  final String name;
  final String artist;
  final List<Track> tracks;
  Album(this.key, this.name, this.artist, this.tracks);
}

List<Album> albumsOf(Iterable<Track> tracks) {
  final by = <String, List<Track>>{};
  for (final t in tracks) {
    by.putIfAbsent(t.albumKey, () => []).add(t);
  }
  final out = [
    for (final e in by.entries)
      Album(e.key, e.value.first.album.isEmpty ? 'Singles' : e.value.first.album, e.value.first.albumArtist,
          albumOrder(e.value))
  ];
  out.sort((a, b) {
    final c = _cmp(a.artist, b.artist);
    return c != 0 ? c : _cmp(a.name, b.name);
  });
  return out;
}

class LibraryPage extends StatelessWidget {
  const LibraryPage({super.key});

  @override
  Widget build(BuildContext context) {
    return DefaultTabController(
      length: 3,
      child: Scaffold(
        appBar: AppBar(
          title: const Text('Library'),
          bottom: const TabBar(tabs: [Tab(text: 'Songs'), Tab(text: 'Artists'), Tab(text: 'Albums')]),
        ),
        body: ListenableBuilder(
          listenable: store,
          builder: (context, _) {
            final tracks = store.tracks;
            if (tracks.isEmpty) {
              return const Center(
                  child: Padding(
                padding: EdgeInsets.all(32),
                child: Text('No songs on this phone yet.\nOpen the Sync tab to pair with your PC and copy your music.',
                    textAlign: TextAlign.center),
              ));
            }
            return TabBarView(children: [
              _SongsTab(sortedSongs(tracks)),
              _ArtistsTab(tracks),
              _AlbumsGrid(albumsOf(tracks)),
            ]);
          },
        ),
      ),
    );
  }
}

class _SongsTab extends StatelessWidget {
  final List<Track> songs;
  const _SongsTab(this.songs);

  @override
  Widget build(BuildContext context) {
    return StreamBuilder(
      stream: audio.player.sequenceStateStream,
      builder: (context, _) => ListView.builder(
        itemCount: songs.length + 1,
        itemBuilder: (context, i) => i == 0
            ? PlayBar(songs)
            : TrackTile(songs[i - 1], onTap: () => audio.playTracks(songs, index: i - 1)),
      ),
    );
  }
}

class _ArtistsTab extends StatelessWidget {
  final List<Track> tracks;
  const _ArtistsTab(this.tracks);

  @override
  Widget build(BuildContext context) {
    final by = <String, List<Track>>{};
    for (final t in tracks) {
      by.putIfAbsent(t.albumArtist, () => []).add(t);
    }
    final names = by.keys.toList()..sort(_cmp);
    return ListView.builder(
      itemCount: names.length,
      itemBuilder: (context, i) {
        final list = by[names[i]]!;
        final albums = list.map((t) => t.albumKey).toSet().length;
        return ListTile(
          leading: CoverArt(list.first, radius: 24),
          title: Text(names[i]),
          subtitle: Text('$albums album${albums == 1 ? '' : 's'} · ${list.length} songs'),
          onTap: () => Navigator.push(context, MaterialPageRoute(builder: (_) => ArtistPage(names[i]))),
        );
      },
    );
  }
}

class _AlbumsGrid extends StatelessWidget {
  final List<Album> albums;
  const _AlbumsGrid(this.albums);

  @override
  Widget build(BuildContext context) {
    return GridView.builder(
      padding: const EdgeInsets.all(12),
      gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
          maxCrossAxisExtent: 200, mainAxisSpacing: 12, crossAxisSpacing: 12, childAspectRatio: 0.78),
      itemCount: albums.length,
      itemBuilder: (context, i) => AlbumCard(albums[i]),
    );
  }
}

class AlbumCard extends StatelessWidget {
  final Album album;
  const AlbumCard(this.album, {super.key});

  @override
  Widget build(BuildContext context) {
    return InkWell(
      borderRadius: BorderRadius.circular(8),
      onTap: () => Navigator.push(context, MaterialPageRoute(builder: (_) => AlbumPage(album.key))),
      child: LayoutBuilder(
        builder: (context, c) => Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          CoverArt(album.tracks.first, size: c.maxWidth, radius: 8),
          const SizedBox(height: 6),
          Text(album.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600)),
          Text(album.artist, maxLines: 1, overflow: TextOverflow.ellipsis, style: Theme.of(context).textTheme.bodySmall),
        ]),
      ),
    );
  }
}

class AlbumPage extends StatelessWidget {
  final String albumKey;
  const AlbumPage(this.albumKey, {super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final tracks = albumOrder(store.tracks.where((t) => t.albumKey == albumKey));
        if (tracks.isEmpty) return Scaffold(appBar: AppBar(), body: const Center(child: Text('Not on this phone')));
        final first = tracks.first;
        return Scaffold(
          appBar: AppBar(title: Text(first.album.isEmpty ? 'Singles' : first.album)),
          body: StreamBuilder(
            stream: audio.player.sequenceStateStream,
            builder: (context, _) => ListView(children: [
              Padding(
                padding: const EdgeInsets.all(16),
                child: Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
                  CoverArt(first, size: 140, radius: 10),
                  const SizedBox(width: 16),
                  Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(first.album.isEmpty ? 'Singles' : first.album, style: Theme.of(context).textTheme.titleLarge),
                    Text(first.albumArtist, style: Theme.of(context).textTheme.titleSmall),
                  ])),
                ]),
              ),
              PlayBar(tracks),
              for (var i = 0; i < tracks.length; i++)
                TrackTile(tracks[i],
                    showCover: false,
                    leading: SizedBox(
                        width: 28, child: Text(tracks[i].number > 0 ? '${tracks[i].number}' : '', textAlign: TextAlign.end)),
                    onTap: () => audio.playTracks(tracks, index: i)),
            ]),
          ),
        );
      },
    );
  }
}

class ArtistPage extends StatelessWidget {
  final String artist;
  const ArtistPage(this.artist, {super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final low = artist.toLowerCase();
        final tracks = store.tracks
            .where((t) => t.albumArtist.toLowerCase() == low || t.artists.any((a) => a.toLowerCase() == low))
            .toList();
        final albums = albumsOf(tracks.where((t) => t.albumArtist.toLowerCase() == low));
        final top = [...tracks]..sort((a, b) => b.plays.compareTo(a.plays));
        return Scaffold(
          appBar: AppBar(title: Text(artist)),
          body: StreamBuilder(
            stream: audio.player.sequenceStateStream,
            builder: (context, _) => ListView(children: [
              PlayBar(sortedSongs(tracks)),
              if (albums.isNotEmpty)
                SizedBox(
                  height: 200,
                  child: ListView.separated(
                    padding: const EdgeInsets.symmetric(horizontal: 16),
                    scrollDirection: Axis.horizontal,
                    itemCount: albums.length,
                    separatorBuilder: (_, _) => const SizedBox(width: 12),
                    itemBuilder: (context, i) => SizedBox(width: 140, child: AlbumCard(albums[i])),
                  ),
                ),
              const Padding(padding: EdgeInsets.fromLTRB(16, 8, 16, 0), child: Text('Most played')),
              for (var i = 0; i < top.length && i < 50; i++)
                TrackTile(top[i], onTap: () => audio.playTracks(top, index: i)),
            ]),
          ),
        );
      },
    );
  }
}

class PlaylistsPage extends StatelessWidget {
  const PlaylistsPage({super.key});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Playlists'), actions: [
        IconButton(
            tooltip: 'New playlist',
            icon: const Icon(Icons.add),
            onPressed: () async {
              final name = await askName(context, 'New playlist');
              if (name != null && name.isNotEmpty && context.mounted) await editMixes(context, 'create', null, name);
            }),
      ]),
      body: ListenableBuilder(
        listenable: store,
        builder: (context, _) {
          final all = store.tracks;
          final starred = all.where((t) => t.starred > 0).toList()..sort((a, b) => b.starred.compareTo(a.starred));
          final most = all.where((t) => t.plays > 0).toList()..sort((a, b) => b.plays.compareTo(a.plays));
          final recent = [...all]..sort((a, b) => b.added.compareTo(a.added));
          final auto = <(String, IconData, List<Track>)>[
            ('Starred', Icons.star, starred),
            ('Most played', Icons.trending_up, most.take(100).toList()),
            ('Recently added', Icons.schedule, recent.take(100).toList()),
          ];
          final mixes = store.playlists.where((p) => p.mix).toList();
          final pcLists = store.playlists.where((p) => !p.mix).toList();
          Widget tile(Playlist p) {
            final here = store.tracksOf(p).length;
            return ListTile(
              leading: CoverArt(store.tracksOf(p).firstOrNull),
              title: Text(p.name),
              subtitle: Text(here == p.tracks.length ? '${p.tracks.length} songs' : '$here of ${p.tracks.length} songs on this phone'),
              onTap: () => Navigator.push(context, MaterialPageRoute(builder: (_) => PlaylistPage(p.id))),
            );
          }

          return ListView(children: [
            for (final a in auto)
              ListTile(
                leading: CircleAvatar(child: Icon(a.$2)),
                title: Text(a.$1),
                subtitle: Text('${a.$3.length} songs'),
                onTap: () => Navigator.push(
                    context, MaterialPageRoute(builder: (_) => SongListPage(title: a.$1, tracks: a.$3))),
              ),
            if (mixes.isNotEmpty) const _Header('My playlists'),
            for (final p in mixes) tile(p),
            if (pcLists.isNotEmpty) const _Header('From downloads'),
            for (final p in pcLists) tile(p),
          ]);
        },
      ),
    );
  }
}

class _Header extends StatelessWidget {
  final String text;
  const _Header(this.text);
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
        child: Text(text, style: Theme.of(context).textTheme.titleSmall?.copyWith(color: Theme.of(context).colorScheme.primary)),
      );
}

class SongListPage extends StatelessWidget {
  final String title;
  final List<Track> tracks;
  const SongListPage({super.key, required this.title, required this.tracks});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: Text(title)),
      body: StreamBuilder(
        stream: audio.player.sequenceStateStream,
        builder: (context, _) => ListView.builder(
          itemCount: tracks.length + 1,
          itemBuilder: (context, i) =>
              i == 0 ? PlayBar(tracks) : TrackTile(tracks[i - 1], onTap: () => audio.playTracks(tracks, index: i - 1)),
        ),
      ),
    );
  }
}

class PlaylistPage extends StatelessWidget {
  final String id;
  const PlaylistPage(this.id, {super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final p = store.playlists.where((p) => p.id == id).firstOrNull;
        if (p == null) return Scaffold(appBar: AppBar(), body: const Center(child: Text('Playlist is gone')));
        final tracks = store.tracksOf(p);
        final missing = p.tracks.length - tracks.length;
        return Scaffold(
          appBar: AppBar(title: Text(p.name), actions: [
            if (p.mix)
              PopupMenuButton<String>(
                onSelected: (v) async {
                  if (v == 'rename') {
                    final name = await askName(context, 'Rename playlist', initial: p.name);
                    if (name != null && name.isNotEmpty && context.mounted) await editMixes(context, 'rename', p.id, name);
                  } else if (v == 'delete') {
                    final ok = await showDialog<bool>(
                        context: context,
                        builder: (ctx) => AlertDialog(
                              title: Text('Delete "${p.name}"?'),
                              content: const Text('The songs stay in your library.'),
                              actions: [
                                TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
                                FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Delete')),
                              ],
                            ));
                    if (ok == true && context.mounted && await editMixes(context, 'delete', p.id, null) && context.mounted) {
                      Navigator.pop(context);
                    }
                  }
                },
                itemBuilder: (_) => const [
                  PopupMenuItem(value: 'rename', child: Text('Rename')),
                  PopupMenuItem(value: 'delete', child: Text('Delete playlist')),
                ],
              ),
          ]),
          body: StreamBuilder(
            stream: audio.player.sequenceStateStream,
            builder: (context, _) => ListView.builder(
              itemCount: tracks.length + 1,
              itemBuilder: (context, i) => i == 0
                  ? PlayBar(tracks,
                      info: missing > 0
                          ? '${tracks.length} songs here, $missing not synced to this phone'
                          : null)
                  : TrackTile(tracks[i - 1],
                      mixId: p.mix ? p.id : null, onTap: () => audio.playTracks(tracks, index: i - 1)),
            ),
          ),
        );
      },
    );
  }
}
