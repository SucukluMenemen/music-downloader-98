import 'package:flutter_test/flutter_test.dart';
import 'package:md98_phone/src/models.dart';

void main() {
  test('Turkish order', () {
    final l = ['Zeynep', 'Şebnem Ferah', 'Sezen Aksu', 'Ümit Besen', 'Ufuk', 'Özdemir Erdoğan', 'Orhan',
      'İbrahim Tatlıses', 'Işın Karaca', 'Hande', 'Çelik', 'Cem', 'abba', 'Ajda', '2Pac', 'Édith Piaf', 'Eagles'];
    l.sort(compareText);
    expect(l, ['2Pac', 'abba', 'Ajda', 'Cem', 'Çelik', 'Eagles', 'Édith Piaf', 'Hande', 'Işın Karaca',
      'İbrahim Tatlıses', 'Orhan', 'Özdemir Erdoğan', 'Sezen Aksu', 'Şebnem Ferah', 'Ufuk', 'Ümit Besen', 'Zeynep']);
  });
}
