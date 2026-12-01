# AI Usage Tray değişiklik notları

## 30 Kasım 2026

- Claude Code hesabı açık görünürken uygulamanın okuduğu erişim anahtarının süresi dolabiliyordu. Uygulama artık anahtarın süresini kontrol ediyor, Claude Code kimlik bilgilerini değiştirdiğinde kotayı yeniden sorguluyor ve HTTP 403 yanıtını ayrı bir kota erişim hatası olarak gösteriyor.
- Canlı sorgu başarısız olduğunda aynı hesap için bellekte tutulan son kota verileri tarihli sayaçlar ve uyarılar devre dışı bırakılarak gösteriliyor. Böylece eski değerler canlı kota bildirimi üretmiyor.
- Claude satırındaki **Giriş yap** düğmesi `claude auth login` komutunu açıyor. Giriş işlemi kapandığında uygulama kotayı tekrar sorguluyor.
- Claude, Antigravity, OpenAI Codex, Gemini CLI, GitHub Copilot, Cursor ve OpenRouter için Türkçe ve İngilizce onar tepki eklendi. Başlığa veya logoya tıklandığında sağlayıcının sıradaki cümlesi görünüyor ve logosu sallanıyor. Sağdaki ok ayrıntıları açıp kapatıyor.
