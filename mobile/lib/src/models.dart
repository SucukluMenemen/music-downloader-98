/// Library data as the PC sends it (see app/musicdl/phonesync.py), kept on the phone as JSON.
class Track {
  final String id;
  final String title;
  final String artist;
  final List<String> artists;
  final String album;
  final String albumArtist;
  final int number;
  final int disc;
  final double duration;
  final double added;
  final String quality;
  final String revision;
  final int size;
  final String ext;
  final double? gain;
  final double? peak;
  final bool lyrics;
  int plays;
  double last;
  double starred;

  Track({
    required this.id,
    required this.title,
    required this.artist,
    required this.artists,
    required this.album,
    required this.albumArtist,
    required this.number,
    required this.disc,
    required this.duration,
    required this.added,
    required this.quality,
    required this.revision,
    required this.size,
    required this.ext,
    this.gain,
    this.peak,
    this.lyrics = false,
    this.plays = 0,
    this.last = 0,
    this.starred = 0,
  });

  static double _d(Object? v) => v is num ? v.toDouble() : 0;
  static int _i(Object? v) => v is num ? v.toInt() : 0;

  factory Track.fromJson(Map<String, dynamic> j) => Track(
        id: j['id'] as String,
        title: (j['title'] ?? '') as String,
        artist: (j['artist'] ?? '') as String,
        artists: ((j['artists'] as List?) ?? const []).whereType<String>().toList(),
        album: (j['album'] ?? '') as String,
        albumArtist: (j['albumArtist'] ?? j['artist'] ?? '') as String,
        number: _i(j['number']),
        disc: _i(j['disc']),
        duration: _d(j['duration']),
        added: _d(j['added']),
        quality: (j['quality'] ?? '') as String,
        revision: (j['revision'] ?? '') as String,
        size: _i(j['size']),
        ext: (j['ext'] ?? 'mp3') as String,
        gain: j['gain'] is num ? (j['gain'] as num).toDouble() : null,
        peak: j['peak'] is num ? (j['peak'] as num).toDouble() : null,
        lyrics: j['lyrics'] == true,
        plays: _i(j['plays']),
        last: _d(j['last']),
        starred: _d(j['starred']),
      );

  Map<String, dynamic> toJson() => {
        'id': id,
        'title': title,
        'artist': artist,
        'artists': artists,
        'album': album,
        'albumArtist': albumArtist,
        'number': number,
        'disc': disc,
        'duration': duration,
        'added': added,
        'quality': quality,
        'revision': revision,
        'size': size,
        'ext': ext,
        'gain': gain,
        'peak': peak,
        'lyrics': lyrics,
        'plays': plays,
        'last': last,
        'starred': starred,
      };

  String get albumKey => '${albumArtist.toLowerCase()}\u0000${album.toLowerCase()}';
}

/// A PC playlist (.m3u8) or a private playlist ("mix"). Both list track ids in order.
class Playlist {
  final String id;
  final String name;
  final List<String> tracks;
  final bool mix;
  Playlist({required this.id, required this.name, required this.tracks, this.mix = false});

  factory Playlist.fromJson(Map<String, dynamic> j, {bool mix = false}) => Playlist(
        id: j['id'] as String,
        name: (j['name'] ?? '') as String,
        tracks: ((j['tracks'] as List?) ?? const []).whereType<String>().toList(),
        mix: j['mix'] == true || mix,
      );

  Map<String, dynamic> toJson() => {'id': id, 'name': name, 'tracks': tracks, 'mix': mix};
}

/// How to reach the PC, from its pairing QR code.
class Pairing {
  final String name;
  final int port;
  final List<String> hosts;
  final String key;
  final String library;
  Pairing({required this.name, required this.port, required this.hosts, required this.key, required this.library});

  factory Pairing.fromJson(Map<String, dynamic> j) => Pairing(
        name: (j['name'] ?? 'PC') as String,
        port: (j['port'] as num).toInt(),
        hosts: ((j['hosts'] as List?) ?? const []).whereType<String>().toList(),
        key: j['key'] as String,
        library: (j['library'] ?? '') as String,
      );

  Map<String, dynamic> toJson() => {'name': name, 'port': port, 'hosts': hosts, 'key': key, 'library': library};
}

String formatDuration(double seconds) {
  final s = seconds.round();
  final h = s ~/ 3600, m = (s % 3600) ~/ 60, r = s % 60;
  final mm = h > 0 ? m.toString().padLeft(2, '0') : '$m';
  return '${h > 0 ? '$h:' : ''}$mm:${r.toString().padLeft(2, '0')}';
}
