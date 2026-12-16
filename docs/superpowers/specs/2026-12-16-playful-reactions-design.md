# Oyunbaz tepkiler — tasarım

Tarih: 2026-12-16 · Durum: kullanıcı onayladı (uygulama logosu değişmiyor)

## Amaç
Kullanıcı logo tepkilerini çok seviyor; paneli daha canlı ve eğlenceli yapmak. Mevcut tepki (tıkla → 420 ms sallanma + sıradaki cümle) kalır.

## Özellikler
1. **Sürükle ve geri dön** (`src/sprite.rs`): sağlayıcı logosunu basılı tutup 6 px'ten fazla çekince logo karttan kopar, ekranın her yerinde fareyi izler. Bırakınca: bırakılan nokta yuvanın üstündeyse paraşütle sallanarak süzülür, değilse jetpack alevleriyle kavis çizerek uçar; yolda konuşma balonunda sağlayıcıya özgü cümle. Esc → hemen dönüş. Uçarken kartta yuva soluk kesikli daire; inince küçük zıplama. Sürüklerken panel kapanmaz.
2. **Ruh hâli cümleleri** (`src/reactions.rs`): tıklamada sağlayıcının durumuna göre havuz seçilir — kritik (herhangi bir aktif pencerede kullanım ≥ %90), hız sınırı (`status_code == "ratelimit"`), taze (aktif pencerelerin hepsi < %5), yoksa mevcut normal cümleler.
3. **Kombo**: 2 sn içinde aynı logoya 5. tıklama → "sinirli": iki kat genlik, 700 ms sallanma, özel cümle; sayaç sıfırlanır.
4. **Uygulama logosu**: başlıktaki logoya tıklayınca gösterge yayı 900 ms boyunca dolup boşalır, yıldız parlar, uygulamanın kendi 10 cümlesinden sıradaki balonla görünür.
5. **Kutlama**: veri güncellemesinde bir kovanın kullanımı ≥ 30 puan düştüyse (pencere yenilendi) ya da "Sıfırla" başarılı olduysa o kartta 1,2 sn parçacık patlaması.
6. **Üzerine gelince**: sağlayıcı ve uygulama logosu fare üzerindeyken %8 büyür (yumuşak geçiş).

## Kısıtlar
- Yeni bağımlılık yok; GDI+ `Canvas` ve mevcut ikonlar. Çizimler (paraşüt, jetpack, alev, parçacık) kodla.
- Tüm metinler `i18n::pick(en, tr)`; her sağlayıcı için paraşüt ve jetpack cümlesi.
- Animasyonlar yalnız panel görünürken zamanlayıcı çalıştırır; boştayken CPU kullanmaz. Tam ekran oyun açıkken sprite başlatılmaz.
- Kompakt modda tepkiler çalışır, kutlama yine kart içinde kalır.

## Yaklaşımlar
1. **Ayrı katmanlı sprite penceresi (seçildi):** logo ekranın her yerine gidebilir; panel değişmez.
2. Panel içinde sürükleme: basit ama ekranın her yerine gidemez; istenen değil.
3. Paneli tam ekran şeffaf yapmak: tıklamaları yutar, riskli.

## Kabul
- `cargo test --release` geçer; ruh hâli seçimi, kombo sayacı, kutlama tespiti ve uçuş yolu (paraşüt/jetpack seçimi, son karede tam yuva konumu) için birim testleri.
- Sürüklerken panel açık kalır; logo yuvasına iner; Esc çalışır; yeni uyarı yok.
