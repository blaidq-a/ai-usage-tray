# AI Usage Tray değişiklik notları

## 16 Aralık 2026 (v2.2.0)

- Tüm sağlayıcılar için hız sınırı koruması eklendi: `Retry-After` başlığına uyuluyor, HTTP 429'da üstel bekleme yapılıyor, bir sağlayıcı en fazla 2 dakikada bir sorgulanıyor ve beklerken son değerler gri olarak geri sayımla gösteriliyor. Claude isteği Claude Code kullanıcı ajanıyla gidiyor.
- Antigravity artık `agy usage --json` ile sorgulanıyor.
- Claude ve Codex sıfırlama hakları panelde görünüyor; **Sıfırla** düğmesi onaydan sonra hakkı doğrudan kullanıyor.
- Logolar sürüklenebiliyor ve paraşüt ya da jetpack ile yerine dönüyor. Ruh hali cümleleri, tıklama kombinasyonları, kutlamalar ve üzerine gelince büyüme eklendi. Tıklamada %5 ihtimalle logo bütün ekranları dolaşan bir tura çıkıyor.

## 30 Kasım 2026

- Claude Code hesabı açık görünürken uygulamanın okuduğu erişim anahtarının süresi dolabiliyordu. Uygulama artık anahtarın süresini kontrol ediyor, Claude Code kimlik bilgilerini değiştirdiğinde kotayı yeniden sorguluyor ve HTTP 403 yanıtını ayrı bir kota erişim hatası olarak gösteriyor.
- Canlı sorgu başarısız olduğunda aynı hesap için bellekte tutulan son kota verileri tarihli sayaçlar ve uyarılar devre dışı bırakılarak gösteriliyor. Böylece eski değerler canlı kota bildirimi üretmiyor.
- Claude satırındaki **Giriş yap** düğmesi `claude auth login` komutunu açıyor. Giriş işlemi kapandığında uygulama kotayı tekrar sorguluyor.
- Claude, Antigravity, OpenAI Codex, Gemini CLI, GitHub Copilot, Cursor ve OpenRouter için Türkçe ve İngilizce onar tepki eklendi. Başlığa veya logoya tıklandığında sağlayıcının sıradaki cümlesi görünüyor ve logosu sallanıyor. Sağdaki ok ayrıntıları açıp kapatıyor.
