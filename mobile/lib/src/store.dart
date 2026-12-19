import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

import 'models.dart';
import 'pc_client.dart';

/// Stable short hash for file names (FNV-1a, 64 bit as hex).
String fnv(String s) {
  var h = BigInt.parse('cbf29ce484222325', radix: 16);
  final prime = BigInt.parse('100000001b3', radix: 16);
  final mask = (BigInt.one << 64) - BigInt.one;
  for (final b in utf8.encode(s)) {
    h = ((h ^ BigInt.from(b)) * prime) & mask;
  }
  return h.toRadixString(16).padLeft(16, '0');
}

String _eventId() {
  final r = Random.secure();
  return List.generate(16, (_) => r.nextInt(256).toRadixString(16).padLeft(2, '0')).join();
}

class SyncProgress {
  final String stage;
  final int done;
  final int total;
  final int bytes;
  final int totalBytes;
  final String current;
  const SyncProgress(this.stage, {this.done = 0, this.total = 0, this.bytes = 0, this.totalBytes = 0, this.current = ''});
  double get fraction => totalBytes > 0 ? (bytes / totalBytes).clamp(0, 1) : (total > 0 ? done / total : 0);
}

/// Everything the phone knows: the catalog from the PC, which songs are on the phone, settings,
/// and plays/stars not yet sent to the PC. Saved as one JSON file next to the music folder.
class LibraryStore extends ChangeNotifier {
  late Directory root;
  Pairing? pairing;
  Map<String, Track> catalog = {};
  List<Playlist> playlists = [];
  Map<String, String> downloaded = {}; // id -> revision on the phone
  Set<String> coversHave = {}; // album cover file names on the phone
  bool syncAll = true;
  Set<String> chosenPlaylists = {};
  bool syncStarred = true;
  bool replayGain = true;
  List<Map<String, dynamic>> pendingPlays = [];
  Map<String, double> pendingStars = {};
  Map<String, dynamic> session = {};
  double lastSync = 0;
  String lastError = '';
  String deviceName = 'Android phone';

  final ValueNotifier<SyncProgress?> progress = ValueNotifier(null);
  bool _cancel = false;
  bool get syncing => progress.value != null;
  Timer? _saveTimer;
  PcClient? _client;

  PcClient? get client {
    if (pairing == null) return null;
    return _client ??= PcClient(pairing!, deviceName: deviceName);
  }

  File get _stateFile => File('${root.path}/library.json');
  Directory get musicDir => Directory('${root.path}/music');
  Directory get coverDir => Directory('${root.path}/covers');
  Directory get lyricsDir => Directory('${root.path}/lyrics');

  Future<void> load() async {
    root = await getApplicationSupportDirectory();
    deviceName = Platform.isIOS ? 'iPhone' : 'Android phone';
    for (final d in [musicDir, coverDir, lyricsDir]) {
      await d.create(recursive: true);
    }
    try {
      final j = jsonDecode(await _stateFile.readAsString()) as Map<String, dynamic>;
      pairing = j['pairing'] == null ? null : Pairing.fromJson(j['pairing'] as Map<String, dynamic>);
      catalog = {
        for (final t in ((j['tracks'] as List?) ?? const []).cast<Map<String, dynamic>>()) t['id'] as String: Track.fromJson(t)
      };
      playlists = ((j['playlists'] as List?) ?? const []).cast<Map<String, dynamic>>().map((p) => Playlist.fromJson(p)).toList();
      downloaded = Map<String, String>.from((j['downloaded'] as Map?) ?? const {});
      syncAll = j['syncAll'] as bool? ?? true;
      chosenPlaylists = ((j['chosen'] as List?) ?? const []).whereType<String>().toSet();
      syncStarred = j['syncStarred'] as bool? ?? true;
      replayGain = j['replayGain'] as bool? ?? true;
      pendingPlays = ((j['pendingPlays'] as List?) ?? const []).cast<Map<String, dynamic>>();
      pendingStars = ((j['pendingStars'] as Map?) ?? const {}).map((k, v) => MapEntry(k as String, (v as num).toDouble()));
      session = Map<String, dynamic>.from((j['session'] as Map?) ?? const {});
      lastSync = (j['lastSync'] as num?)?.toDouble() ?? 0;
    } catch (_) {
      // first start, or an unreadable file: start empty (music files are re-used on the next sync)
    }
    // trust only files that are really there
    final present = <String>{};
    await for (final f in musicDir.list()) {
      final name = f.uri.pathSegments.last;
      if (!name.endsWith('.part')) present.add(name.split('.').first);
    }
    downloaded.removeWhere((id, _) => !present.contains(id));
    await for (final f in coverDir.list()) {
      coversHave.add(f.uri.pathSegments.last);
    }
    notifyListeners();
  }

  Future<void> save() async {
    _saveTimer?.cancel();
    final data = {
      'pairing': pairing?.toJson(),
      'tracks': catalog.values.map((t) => t.toJson()).toList(),
      'playlists': playlists.map((p) => p.toJson()).toList(),
      'downloaded': downloaded,
      'syncAll': syncAll,
      'chosen': chosenPlaylists.toList(),
      'syncStarred': syncStarred,
      'replayGain': replayGain,
      'pendingPlays': pendingPlays,
      'pendingStars': pendingStars,
      'session': session,
      'lastSync': lastSync,
    };
    final tmp = File('${_stateFile.path}.tmp');
    await tmp.writeAsString(jsonEncode(data), flush: true);
    await tmp.rename(_stateFile.path);
  }

  void saveSoon() {
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(seconds: 2), save);
  }

  // ------------------------------------------------------------------ what's playable
  bool isOnPhone(String id) => downloaded.containsKey(id);
  List<Track> get tracks => [for (final id in downloaded.keys) if (catalog[id] != null) catalog[id]!];
  File fileFor(Track t) => File('${musicDir.path}/${t.id}.${t.ext}');
  String coverName(Track t) => '${fnv(t.albumKey.isEmpty ? t.id : t.albumKey)}.jpg';
  File? coverFor(Track t) {
    final n = coverName(t);
    return coversHave.contains(n) ? File('${coverDir.path}/$n') : null;
  }

  File lyricsFile(Track t) => File('${lyricsDir.path}/${t.id}.txt');

  List<Track> tracksOf(Playlist p) => [for (final id in p.tracks) if (isOnPhone(id) && catalog[id] != null) catalog[id]!];

  // ------------------------------------------------------------------ listening
  void recordPlay(Track t) {
    final now = DateTime.now().millisecondsSinceEpoch / 1000;
    t.plays += 1;
    t.last = now;
    pendingPlays.add({'event': _eventId(), 'id': t.id, 'ts': now});
    saveSoon();
    notifyListeners();
  }

  void toggleStar(Track t) {
    t.starred = t.starred > 0 ? 0 : DateTime.now().millisecondsSinceEpoch / 1000;
    pendingStars[t.id] = t.starred;
    saveSoon();
    notifyListeners();
  }

  void setSession(Map<String, dynamic> s) {
    session = s;
    saveSoon();
  }

  void setOption({bool? all, bool? starred, bool? gain, String? toggle}) {
    if (all != null) syncAll = all;
    if (starred != null) syncStarred = starred;
    if (gain != null) replayGain = gain;
    if (toggle != null && !chosenPlaylists.remove(toggle)) chosenPlaylists.add(toggle);
    saveSoon();
    notifyListeners();
  }

  // ------------------------------------------------------------------ pairing
  Future<void> pair(String code) async {
    final p = PcClient.parseCode(code);
    final c = PcClient(p, deviceName: deviceName);
    await c.host(); // must answer before we keep it
    if (pairing != null && pairing!.library != p.library) {
      // another PC's library: old songs no longer match it
      await _deleteAllMusic();
      catalog = {};
      playlists = [];
    }
    pairing = p;
    _client = c;
    await save();
    notifyListeners();
  }

  Future<void> unpair({bool deleteMusic = false}) async {
    pairing = null;
    _client = null;
    if (deleteMusic) {
      await _deleteAllMusic();
      catalog = {};
      playlists = [];
    }
    await save();
    notifyListeners();
  }

  Future<void> _deleteAllMusic() async {
    for (final d in [musicDir, coverDir, lyricsDir]) {
      if (await d.exists()) await d.delete(recursive: true);
      await d.create(recursive: true);
    }
    downloaded.clear();
    coversHave.clear();
  }

  // ------------------------------------------------------------------ sync
  /// Song ids the phone should hold, given the sync choices.
  Set<String> wanted() {
    if (syncAll) return catalog.keys.toSet();
    final out = <String>{};
    for (final p in playlists) {
      if (chosenPlaylists.contains(p.id)) out.addAll(p.tracks);
    }
    if (syncStarred) out.addAll(catalog.values.where((t) => t.starred > 0).map((t) => t.id));
    return out..removeWhere((id) => !catalog.containsKey(id));
  }

  int sizeOf(Iterable<String> ids) => ids.fold(0, (s, id) => s + (catalog[id]?.size ?? 0));

  void cancelSync() => _cancel = true;

  Future<void> sendReport() async {
    final c = client;
    if (c == null || (pendingPlays.isEmpty && pendingStars.isEmpty)) return;
    final plays = [...pendingPlays];
    final stars = {...pendingStars};
    await c.report(plays, stars);
    pendingPlays.removeWhere(plays.contains);
    stars.forEach((k, v) {
      if (pendingStars[k] == v) pendingStars.remove(k);
    });
    await save();
  }

  /// Full sync: send plays, read the catalog, fetch what's new or changed, drop what's no longer wanted.
  Future<String> sync({bool catalogOnly = false}) async {
    final c = client;
    if (c == null) throw PcException('Pair with your PC first.');
    if (syncing) return 'Already syncing';
    _cancel = false;
    lastError = '';
    try {
      progress.value = const SyncProgress('Connecting to your PC…');
      c.forgetHost();
      await c.host();
      progress.value = const SyncProgress('Sending your plays…');
      await sendReport();
      progress.value = const SyncProgress('Reading the library…');
      final cat = await c.catalog();
      final newCatalog = <String, Track>{};
      for (final j in (cat['tracks'] as List).cast<Map<String, dynamic>>()) {
        final t = Track.fromJson(j);
        // keep plays/stars made on the phone since the report (none, normally)
        if (pendingStars.containsKey(t.id)) t.starred = pendingStars[t.id]!;
        newCatalog[t.id] = t;
      }
      catalog = newCatalog;
      playlists = [
        ...(cat['playlists'] as List).cast<Map<String, dynamic>>().map((p) => Playlist.fromJson(p)),
        ...((cat['mixes'] as List?) ?? const []).cast<Map<String, dynamic>>().map((p) => Playlist.fromJson(p, mix: true)),
      ];
      notifyListeners();
      if (catalogOnly) {
        await save();
        return 'Library updated';
      }

      final want = wanted();
      final remove = downloaded.keys.where((id) => !want.contains(id)).toList();
      for (final id in remove) {
        final t = catalog[id];
        final files = musicDir.listSync().whereType<File>().where((f) => f.uri.pathSegments.last.startsWith('$id.'));
        for (final f in files) {
          await f.delete();
        }
        downloaded.remove(id);
        if (t != null) {
          final lf = lyricsFile(t);
          if (await lf.exists()) await lf.delete();
        }
      }
      final need = want.where((id) => downloaded[id] != catalog[id]!.revision).toList()
        ..sort((a, b) => compareText(catalog[a]!.artist, catalog[b]!.artist));
      final total = sizeOf(need);
      var done = 0, bytes = 0, failed = 0;
      var current = '';
      void tick() => progress.value =
          SyncProgress('Copying songs', done: done, total: need.length, bytes: bytes, totalBytes: total, current: current);
      tick();
      var next = 0;
      Future<void> worker() async {
        while (!_cancel && next < need.length) {
          final id = need[next++];
          final t = catalog[id]!;
          current = '${t.artist} – ${t.title}';
          tick();
          var got = 0;
          try {
            // a changed song may have a new file type: drop the old file first
            for (final f in musicDir.listSync().whereType<File>()) {
              final n = f.uri.pathSegments.last;
              if (n.startsWith('$id.') && n != '$id.${t.ext}' && !n.endsWith('.part')) await f.delete();
            }
            await c.downloadFile(id, fileFor(t), onBytes: (n) {
              got += n;
              bytes += n;
              tick();
            });
            downloaded[id] = t.revision;
            if (t.lyrics) {
              final text = await c.lyrics(id);
              if (text != null) await lyricsFile(t).writeAsString(text);
            }
          } catch (e) {
            bytes -= got;
            failed++;
            lastError = '$e';
          }
          done++;
          tick();
          if (done % 20 == 0) {
            saveSoon();
            notifyListeners();
          }
        }
      }

      await Future.wait([worker(), worker(), worker()]);
      // album covers, one per album
      final albums = <String, Track>{};
      for (final id in downloaded.keys) {
        final t = catalog[id];
        if (t != null && !coversHave.contains(coverName(t))) albums.putIfAbsent(coverName(t), () => t);
      }
      var coverDone = 0;
      for (final e in albums.entries) {
        if (_cancel) break;
        progress.value = SyncProgress('Album covers', done: coverDone++, total: albums.length, current: e.value.album);
        try {
          final b = await c.cover(e.value.id, size: 600);
          if (b != null) {
            await File('${coverDir.path}/${e.key}').writeAsBytes(b);
            coversHave.add(e.key);
          }
        } catch (_) {}
      }
      lastSync = DateTime.now().millisecondsSinceEpoch / 1000;
      await save();
      notifyListeners();
      if (_cancel) return 'Sync stopped. ${done - failed} song(s) copied.';
      final parts = <String>[];
      parts.add(need.isEmpty ? 'Everything is up to date' : '${done - failed} song(s) copied');
      if (remove.isNotEmpty) parts.add('${remove.length} removed');
      if (failed > 0) parts.add('$failed failed ($lastError)');
      return parts.join(', ');
    } catch (e) {
      lastError = '$e';
      await save();
      notifyListeners();
      rethrow;
    } finally {
      progress.value = null;
    }
  }

  /// Replace the private playlists after an edit made on the PC through the phone.
  void applyMixes(List<Map<String, dynamic>> mixes) {
    playlists = [
      ...playlists.where((p) => !p.mix),
      ...mixes.map((m) => Playlist.fromJson(m, mix: true)),
    ];
    saveSoon();
    notifyListeners();
  }

  int get bytesOnPhone => sizeOf(downloaded.keys);
}
