import 'package:flutter/material.dart';
import 'package:just_audio_background/just_audio_background.dart';

import 'src/app_state.dart';
import 'src/player.dart';
import 'src/store.dart';
import 'ui/pages.dart';
import 'ui/player_ui.dart';
import 'ui/search_page.dart';
import 'ui/sync_page.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await JustAudioBackground.init(
    androidNotificationChannelId: 'com.sucuklumenemen.md98.playback',
    androidNotificationChannelName: 'Playback',
    androidNotificationOngoing: true,
    androidNotificationIcon: 'mipmap/ic_launcher',
  );
  store = LibraryStore();
  await store.load();
  audio = PlayerService(store);
  await audio.init();
  runApp(const Md98App());
  // send plays from earlier listening in the background; silently retried on the next sync
  store.sendReport().catchError((_) {});
}

class Md98App extends StatelessWidget {
  const Md98App({super.key});

  @override
  Widget build(BuildContext context) {
    ThemeData theme(Brightness b) => ThemeData(
          colorScheme: ColorScheme.fromSeed(seedColor: const Color(0xFF2E7D6B), brightness: b),
          useMaterial3: true,
        );
    return MaterialApp(
      title: 'Music Downloader 98',
      debugShowCheckedModeBanner: false,
      theme: theme(Brightness.light),
      darkTheme: theme(Brightness.dark),
      themeMode: ThemeMode.dark,
      home: const Home(),
    );
  }
}

class Home extends StatefulWidget {
  const Home({super.key});
  @override
  State<Home> createState() => _HomeState();
}

class _HomeState extends State<Home> {
  late int tab = store.pairing == null ? 3 : 0;
  final _navKeys = List.generate(4, (_) => GlobalKey<NavigatorState>());

  @override
  Widget build(BuildContext context) {
    const pages = [LibraryPage(), PlaylistsPage(), SearchPage(), SyncPage()];
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop) return;
        final nav = _navKeys[tab].currentState;
        if (nav != null && nav.canPop()) {
          nav.pop();
        } else if (tab != 0) {
          setState(() => tab = 0);
        }
      },
      child: Scaffold(
        body: IndexedStack(index: tab, children: [
          for (var i = 0; i < pages.length; i++)
            Navigator(
              key: _navKeys[i],
              onGenerateRoute: (_) => MaterialPageRoute(builder: (_) => pages[i]),
            ),
        ]),
        bottomNavigationBar: Column(mainAxisSize: MainAxisSize.min, children: [
          const MiniPlayer(),
          NavigationBar(
            selectedIndex: tab,
            onDestinationSelected: (i) {
              if (i == tab) _navKeys[i].currentState?.popUntil((r) => r.isFirst);
              setState(() => tab = i);
            },
            destinations: const [
              NavigationDestination(icon: Icon(Icons.library_music_outlined), selectedIcon: Icon(Icons.library_music), label: 'Library'),
              NavigationDestination(icon: Icon(Icons.queue_music_outlined), selectedIcon: Icon(Icons.queue_music), label: 'Playlists'),
              NavigationDestination(icon: Icon(Icons.search), label: 'Search'),
              NavigationDestination(icon: Icon(Icons.sync), label: 'Sync'),
            ],
          ),
        ]),
      ),
    );
  }
}
