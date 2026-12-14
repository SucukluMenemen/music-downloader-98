import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import '../src/app_state.dart';
import '../src/store.dart';
import 'widgets.dart';

String size(int b) => b >= 1e9 ? '${(b / 1e9).toStringAsFixed(1)} GB' : '${(b / 1e6).toStringAsFixed(0)} MB';

String ago(double ts) {
  if (ts <= 0) return 'never';
  final d = DateTime.now().difference(DateTime.fromMillisecondsSinceEpoch((ts * 1000).round()));
  if (d.inMinutes < 2) return 'just now';
  if (d.inHours < 2) return '${d.inMinutes} minutes ago';
  if (d.inDays < 2) return '${d.inHours} hours ago';
  return '${d.inDays} days ago';
}

class SyncPage extends StatelessWidget {
  const SyncPage({super.key});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Sync')),
      body: ListenableBuilder(
        listenable: store,
        builder: (context, _) => store.pairing == null ? const _PairView() : _SyncView(store.catalog.length + store.downloaded.length),
      ),
    );
  }
}

class _PairView extends StatelessWidget {
  const _PairView();

  @override
  Widget build(BuildContext context) {
    return ListView(padding: const EdgeInsets.all(24), children: [
      const Icon(Icons.computer, size: 72),
      const SizedBox(height: 16),
      Text('Pair with your PC', textAlign: TextAlign.center, style: Theme.of(context).textTheme.headlineSmall),
      const SizedBox(height: 12),
      const Text(
        'On the PC, open Music Downloader 98, go to the Phone tab and switch on Phone sync. '
        'Then scan the code it shows. The phone must be on the same Wi-Fi.',
        textAlign: TextAlign.center,
      ),
      const SizedBox(height: 24),
      FilledButton.icon(
        icon: const Icon(Icons.qr_code_scanner),
        label: const Text('Scan the code'),
        onPressed: () async {
          final code = await Navigator.push<String>(context, MaterialPageRoute(builder: (_) => const ScanPage()));
          if (code != null && context.mounted) await _pair(context, code);
        },
      ),
      const SizedBox(height: 8),
      OutlinedButton.icon(
        icon: const Icon(Icons.content_paste),
        label: const Text('Paste the code instead'),
        onPressed: () async {
          final ctl = TextEditingController();
          final code = await showDialog<String>(
            context: context,
            builder: (ctx) => AlertDialog(
              title: const Text('Pairing code'),
              content: TextField(
                  controller: ctl,
                  decoration: const InputDecoration(hintText: 'md98:…'),
                  maxLines: 3,
                  autocorrect: false,
                  enableSuggestions: false,
                  keyboardType: TextInputType.visiblePassword),
              actions: [
                TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
                FilledButton(onPressed: () => Navigator.pop(ctx, ctl.text), child: const Text('Pair')),
              ],
            ),
          );
          if (code != null && code.trim().isNotEmpty && context.mounted) await _pair(context, code);
        },
      ),
    ]);
  }

  Future<void> _pair(BuildContext context, String code) async {
    // this page is replaced once paired, so keep the navigator and messenger we need
    final nav = Navigator.of(context, rootNavigator: true);
    final messenger = ScaffoldMessenger.of(context);
    showDialog(
        context: context,
        barrierDismissible: false,
        builder: (_) => const AlertDialog(content: Row(children: [CircularProgressIndicator(), SizedBox(width: 20), Text('Connecting…')])));
    try {
      await store.pair(code);
      nav.pop();
      await store.sync(catalogOnly: true);
      messenger.showSnackBar(const SnackBar(content: Text('Paired. Choose what to copy, then tap Sync now.')));
    } catch (e) {
      if (nav.canPop()) nav.pop();
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }
}

class ScanPage extends StatefulWidget {
  const ScanPage({super.key});
  @override
  State<ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends State<ScanPage> {
  bool done = false;
  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Scan the code on your PC')),
      body: MobileScanner(
        onDetect: (capture) {
          if (done) return;
          for (final b in capture.barcodes) {
            final v = b.rawValue;
            if (v != null && v.startsWith('md98:')) {
              done = true;
              Navigator.pop(context, v);
              return;
            }
          }
        },
      ),
    );
  }
}

class _SyncView extends StatelessWidget {
  // rebuilt on every store change (a const widget would be skipped)
  final int stamp;
  const _SyncView(this.stamp);

  @override
  Widget build(BuildContext context) {
    final p = store.pairing!;
    final want = store.wanted();
    final wantSize = store.sizeOf(want);
    final pcLists = store.playlists;
    return ListView(children: [
      ListTile(
        leading: const CircleAvatar(child: Icon(Icons.computer)),
        title: Text(p.name),
        subtitle: Text('Last sync: ${ago(store.lastSync)}'
            '${store.pendingPlays.isEmpty ? '' : ' · ${store.pendingPlays.length} plays to send'}'),
        trailing: PopupMenuButton<String>(
          onSelected: (v) => _unpair(context, v == 'delete'),
          itemBuilder: (_) => const [
            PopupMenuItem(value: 'keep', child: Text('Unpair (keep music)')),
            PopupMenuItem(value: 'delete', child: Text('Unpair and delete music')),
          ],
        ),
      ),
      ValueListenableBuilder<SyncProgress?>(
        valueListenable: store.progress,
        builder: (context, prog, _) => Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
          child: prog == null
              ? Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  FilledButton.icon(
                    icon: const Icon(Icons.sync),
                    label: const Text('Sync now'),
                    onPressed: () async {
                      try {
                        final r = await store.sync();
                        if (context.mounted) snack(context, r);
                      } catch (e) {
                        if (context.mounted) snack(context, '$e');
                      }
                    },
                  ),
                  if (store.lastError.isNotEmpty)
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Text(store.lastError, style: TextStyle(color: Theme.of(context).colorScheme.error)),
                    ),
                ])
              : Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Text(prog.stage, style: Theme.of(context).textTheme.titleSmall),
                  const SizedBox(height: 8),
                  LinearProgressIndicator(value: prog.total > 0 ? prog.fraction : null),
                  const SizedBox(height: 6),
                  Text([
                    if (prog.total > 0) '${prog.done} of ${prog.total}',
                    if (prog.totalBytes > 0) '${size(prog.bytes)} of ${size(prog.totalBytes)}',
                  ].join(' · ')),
                  if (prog.current.isNotEmpty)
                    Text(prog.current, maxLines: 1, overflow: TextOverflow.ellipsis, style: Theme.of(context).textTheme.bodySmall),
                  Align(alignment: Alignment.centerRight, child: TextButton(onPressed: store.cancelSync, child: const Text('Stop'))),
                ]),
        ),
      ),
      ListTile(
        leading: const Icon(Icons.sd_storage),
        title: Text('${store.downloaded.length} songs on this phone (${size(store.bytesOnPhone)})'),
        subtitle: Text('After syncing: ${want.length} songs (${size(wantSize)}) of ${store.catalog.length} on the PC'),
      ),
      const Divider(),
      SwitchListTile(
        title: const Text('Copy my whole library'),
        subtitle: const Text('Turn off to choose playlists'),
        value: store.syncAll,
        onChanged: (v) => store.setOption(all: v),
      ),
      if (!store.syncAll) ...[
        CheckboxListTile(
          title: const Text('Starred songs'),
          value: store.syncStarred,
          onChanged: (v) => store.setOption(starred: v ?? false),
        ),
        for (final pl in pcLists)
          CheckboxListTile(
            title: Text(pl.name),
            subtitle: Text('${pl.tracks.length} songs · ${size(store.sizeOf(pl.tracks.toSet()))}${pl.mix ? ' · my playlist' : ''}'),
            value: store.chosenPlaylists.contains(pl.id),
            onChanged: (_) => store.setOption(toggle: pl.id),
          ),
      ],
      const Divider(),
      SwitchListTile(
        title: const Text('Volume levelling'),
        subtitle: const Text('Uses ReplayGain from the PC so songs play at a similar loudness'),
        value: store.replayGain,
        onChanged: (v) => store.setOption(gain: v),
      ),
      const SizedBox(height: 24),
    ]);
  }

  Future<void> _unpair(BuildContext context, bool delete) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(delete ? 'Unpair and delete the music?' : 'Unpair this phone?'),
        content: Text(delete
            ? 'All songs copied to this phone are deleted. They stay on your PC.'
            : 'The songs stay on this phone, but it stops syncing until you pair again.'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: Text(delete ? 'Delete' : 'Unpair')),
        ],
      ),
    );
    if (ok == true) {
      if (delete) await audio.player.stop();
      await store.unpair(deleteMusic: delete);
    }
  }
}
