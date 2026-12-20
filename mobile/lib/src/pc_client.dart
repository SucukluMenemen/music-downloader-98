import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

import 'models.dart';

class PcException implements Exception {
  final String message;
  PcException(this.message);
  @override
  String toString() => message;
}

/// Talks to the Phone sync server in the PC app. Tries each address from the QR code and
/// remembers the first one that answers.
class PcClient {
  Pairing pairing;
  final String deviceName;
  String? _host;
  final http.Client _http = http.Client();

  PcClient(this.pairing, {this.deviceName = 'Phone'});

  /// Decode the text in the pairing QR code ("md98:" + base64 JSON).
  static Pairing parseCode(String code) {
    code = code.replaceAll(RegExp(r'\s'), '');
    if (!code.startsWith('md98:')) throw PcException('This is not a Music Downloader pairing code.');
    var b = code.substring(5);
    b = b.padRight((b.length + 3) ~/ 4 * 4, '=');
    try {
      final j = jsonDecode(utf8.decode(base64Url.decode(b))) as Map<String, dynamic>;
      return Pairing.fromJson(j);
    } catch (_) {
      throw PcException('The pairing code is damaged. Copy it again from the PC.');
    }
  }

  Map<String, String> get _headers => {
        'Authorization': 'Bearer ${pairing.key}',
        'X-Device': deviceName,
      };

  Uri _uri(String host, String path, [Map<String, String>? q]) =>
      Uri(scheme: 'http', host: host, port: pairing.port, path: path, queryParameters: q);

  /// Find an address that answers. Throws when the PC can't be reached.
  Future<String> host() async {
    if (_host != null) return _host!;
    final hosts = [...pairing.hosts];
    Object? lastError;
    for (final h in hosts) {
      try {
        final r = await _http.get(_uri(h, '/v1/hello'), headers: _headers).timeout(const Duration(seconds: 4));
        if (r.statusCode == 401) throw PcException('The PC no longer knows this phone. Pair it again.');
        if (r.statusCode == 200) {
          final j = jsonDecode(r.body) as Map<String, dynamic>;
          if (pairing.library.isNotEmpty && j['library'] != pairing.library) {
            throw PcException('This is a different library than the one this phone was paired with.');
          }
          _host = h;
          return h;
        }
      } on PcException {
        rethrow;
      } catch (e) {
        lastError = e;
      }
    }
    throw PcException('Can\'t reach ${pairing.name}. Is the PC app open with Phone sync on, '
        'and is the phone on the same Wi-Fi?${lastError == null ? '' : ''}');
  }

  void forgetHost() => _host = null;

  Future<dynamic> _getJson(String path, [Map<String, String>? q, Duration timeout = const Duration(seconds: 60)]) async {
    final h = await host();
    try {
      final r = await _http.get(_uri(h, path, q), headers: _headers).timeout(timeout);
      return _decode(r);
    } on SocketException {
      forgetHost();
      rethrow;
    } on TimeoutException {
      forgetHost();
      rethrow;
    }
  }

  Future<dynamic> _postJson(String path, Object body) async {
    final h = await host();
    final r = await _http
        .post(_uri(h, path), headers: {..._headers, 'Content-Type': 'application/json'}, body: jsonEncode(body))
        .timeout(const Duration(seconds: 60));
    return _decode(r);
  }

  dynamic _decode(http.Response r) {
    if (r.statusCode == 401) throw PcException('The PC no longer knows this phone. Pair it again.');
    final body = r.body.isEmpty ? null : jsonDecode(utf8.decode(r.bodyBytes));
    if (r.statusCode >= 400) {
      throw PcException(body is Map && body['error'] != null ? '${body['error']}' : 'PC error ${r.statusCode}');
    }
    return body;
  }

  Future<Map<String, dynamic>> catalog() async =>
      (await _getJson('/v1/catalog', null, const Duration(minutes: 5))) as Map<String, dynamic>;

  /// Download a song to [dest], writing to a .part file first so a broken download is never played.
  Future<void> downloadFile(String id, File dest, {void Function(int bytes)? onBytes}) async {
    final h = await host();
    final req = http.Request('GET', _uri(h, '/v1/file/$id'))..headers.addAll(_headers);
    final res = await _http.send(req).timeout(const Duration(seconds: 30));
    if (res.statusCode != 200) {
      throw PcException(res.statusCode == 404 ? 'Song is gone from the PC' : 'PC error ${res.statusCode}');
    }
    final part = File('${dest.path}.part');
    await part.parent.create(recursive: true);
    final sink = part.openWrite();
    try {
      await for (final chunk in res.stream.timeout(const Duration(seconds: 30))) {
        sink.add(chunk);
        onBytes?.call(chunk.length);
      }
      await sink.flush();
      await sink.close();
      if (await dest.exists()) await dest.delete();
      await part.rename(dest.path);
    } catch (_) {
      await sink.close().catchError((_) {});
      if (await part.exists()) await part.delete();
      rethrow;
    }
  }

  /// Cover JPEG bytes, or null when the song has no art.
  Future<List<int>?> cover(String id, {int size = 720}) async {
    final h = await host();
    final r = await _http.get(_uri(h, '/v1/cover/$id', {'size': '$size'}), headers: _headers).timeout(const Duration(seconds: 30));
    return r.statusCode == 200 ? r.bodyBytes : null;
  }

  Future<String?> lyrics(String id) async {
    final h = await host();
    final r = await _http.get(_uri(h, '/v1/lyrics/$id'), headers: _headers).timeout(const Duration(seconds: 30));
    return r.statusCode == 200 ? utf8.decode(r.bodyBytes) : null;
  }

  Future<Map<String, dynamic>> report(List<Map<String, dynamic>> plays, Map<String, double> stars) async =>
      (await _postJson('/v1/report', {'plays': plays, 'stars': stars})) as Map<String, dynamic>;

  Future<List<Map<String, dynamic>>> editMix(String action, String? id, Object? value) async {
    final r = await _postJson('/v1/mix', {'action': action, 'id': id, 'value': value}) as Map<String, dynamic>;
    return ((r['mixes'] as List?) ?? const []).cast<Map<String, dynamic>>();
  }

  Future<List<Map<String, dynamic>>> search(String q) async {
    final r = await _getJson('/v1/search', {'q': q}) as Map<String, dynamic>;
    return ((r['results'] as List?) ?? const []).cast<Map<String, dynamic>>();
  }

  Future<Map<String, dynamic>> download(List<String> keys, {String mix = '', String newMix = ''}) async =>
      (await _postJson('/v1/download', {'songs': keys, 'mix': mix, 'new_mix': newMix})) as Map<String, dynamic>;

  Future<List<Map<String, dynamic>>> jobs() async {
    final r = await _getJson('/v1/jobs') as Map<String, dynamic>;
    return ((r['jobs'] as List?) ?? const []).cast<Map<String, dynamic>>();
  }
}
