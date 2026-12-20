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

// ---------------------------------------------------------------- alphabetical order
// Turkish alphabet order (ç after c, ğ after g, ı before i, ö after o, ş after s, ü after u),
// with q, w, x where English puts them. Other accented letters sort with their plain letter.
const _order = 'aâàáäãåbcçdeéèêëfgğhıiîíìïjklmnoöóòôõpqrsştuüûúùvwxyz';
const _fold = {'æ': 'a', 'ñ': 'n', 'ß': 's', 'ÿ': 'y', 'ý': 'y', 'œ': 'o', 'ø': 'o'};
final _keys = <String, List<int>>{};

String _lowerTr(String s) => s.replaceAll('I', 'ı').replaceAll('İ', 'i').toLowerCase();

int _rank(String ch) {
  final c = _fold[ch] ?? ch;
  final i = _order.indexOf(c);
  if (i >= 0) {
    // accented variants of a non-Turkish letter tie with the plain letter
    const same = {'â': 'a', 'à': 'a', 'á': 'a', 'ä': 'a', 'ã': 'a', 'å': 'a', 'é': 'e', 'è': 'e', 'ê': 'e', 'ë': 'e',
      'î': 'i', 'í': 'i', 'ì': 'i', 'ï': 'i', 'ó': 'o', 'ò': 'o', 'ô': 'o', 'õ': 'o', 'û': 'u', 'ú': 'u', 'ù': 'u'};
    return 1000 + _order.indexOf(same[c] ?? c);
  }
  final u = c.codeUnitAt(0);
  if (u >= 0x30 && u <= 0x39) return 500 + u;             // digits before letters
  if (u < 0x80) return u;                                 // spaces and punctuation first
  return 2000 + u;                                        // other scripts after Latin letters
}

List<int> sortKey(String s) => _keys.putIfAbsent(s, () {
      final t = _lowerTr(s.trim());
      return [for (final r in t.runes) _rank(String.fromCharCode(r))];
    });

/// Compare two names in Turkish alphabetical order, ignoring case.
int compareText(String a, String b) {
  final x = sortKey(a), y = sortKey(b);
  for (var i = 0; i < x.length && i < y.length; i++) {
    if (x[i] != y[i]) return x[i] - y[i];
  }
  return x.length != y.length ? x.length - y.length : a.compareTo(b);
}

/// Lower case with Turkish letters made plain, so "sarilirim" finds "Sarılırım".
String searchFold(String s) {
  const plain = {'ç': 'c', 'ğ': 'g', 'ı': 'i', 'ö': 'o', 'ş': 's', 'ü': 'u', 'â': 'a', 'î': 'i', 'û': 'u',
    'é': 'e', 'è': 'e', 'ê': 'e', 'á': 'a', 'à': 'a', 'ä': 'a', 'ó': 'o', 'ñ': 'n'};
  final t = _lowerTr(s);
  final b = StringBuffer();
  for (final r in t.runes) {
    final ch = String.fromCharCode(r);
    b.write(plain[ch] ?? ch);
  }
  return b.toString();
}
