use crate::i18n;

pub const COUNT: usize = 10;

pub fn line(provider: &str, index: usize) -> &'static str {
    let lines: [(&str, &str); COUNT] = match provider {
        "claude" => [
            ("Hey, I'm working!", "Ah, rahatsız etme, çalışıyorum!"),
            ("I was halfway through a thought.", "Tam cümlenin ortasındaydım."),
            ("Shh, my context window is listening.", "Şşş, bağlam pencerem dinliyor."),
            ("You startled my footnotes.", "Dipnotlarımı ürküttün."),
            ("Give me a second to think.", "Bir saniye, düşüneyim."),
            ("Can I finish this paragraph first?", "Önce şu paragrafı bitireyim mi?"),
            ("Careful, my ideas are still wet.", "Dikkat, fikirlerimin boyası kurumadı."),
            ("Tea first, essay second.", "Önce çay, sonra makale."),
            ("I felt that in my tokens.", "Bunu tokenlarımda hissettim."),
            ("Okay, you have my attention.", "Peki, bütün dikkatim sende."),
        ],
        "antigravity" => [
            ("Whoa, I'm drifting!", "Hop, yörüngemden çıkıyorum!"),
            ("Was that turbulence?", "O da ne, türbülans mı?"),
            ("My coffee is floating again.", "Kahvem yine havada kaldı."),
            ("Easy, I'm lining up a landing.", "Yavaş, inişe geçiyorum."),
            ("Houston, someone clicked me.", "Houston, biri bana tıkladı."),
            ("That was a very small asteroid.", "Çok küçük bir asteroitti bu."),
            ("Seat belts, please.", "Kemerleri bağlayalım, lütfen."),
            ("I dropped my gravity somewhere.", "Yer çekimimi bir yerde düşürdüm."),
            ("Orbit correction complete.", "Yörünge düzeltildi, devam ediyorum."),
            ("Do we have clearance for takeoff?", "Kalkış iznimiz var mı?"),
        ],
        "codex" => [
            ("Hey, the build is still running!", "Hey, derleme daha bitmedi!"),
            ("Did you just poke production?", "Canlı ortama mı dokundun sen?"),
            ("Shh, the tests are sleeping.", "Şşş, testler uyuyor."),
            ("One click, zero merge conflicts.", "Bir tık, sıfır birleştirme çakışması."),
            ("That wasn't in the spec.", "Bu, iş tanımında yoktu."),
            ("Hold that thought. I'm debugging.", "Bir saniye, hatayı ayıklıyorum."),
            ("Great, now I lost my semicolon.", "Harika, noktalı virgülüm kayboldu."),
            ("Have you tried clicking it again?", "Bir daha tıklamayı denedin mi?"),
            ("I promise it's a tiny patch.", "Söz, bu sefer küçücük bir yama."),
            ("That goes in the changelog.", "Bunu değişiklik notlarına yazıyorum."),
        ],
        "gemini" => [
            ("Both twins felt that.", "İkizlerin ikisi de hissetti."),
            ("I had two ideas. Now I have three.", "İki fikrim vardı, şimdi üç oldu."),
            ("Wait, my other tab is thinking.", "Dur, diğer sekmem düşünüyor."),
            ("The stars are still loading.", "Yıldızlar hâlâ yükleniyor."),
            ("Which one of us did you click?", "İkimizden hangimize tıkladın?"),
            ("Give me a sign. Oh, you did.", "Bir işaret ver. Ha, verdin zaten."),
            ("I was organizing the constellations.", "Takımyıldızları düzenliyordum."),
            ("That spark was mine, thanks.", "O kıvılcım benimdi, sağ ol."),
            ("Let me ask my twin.", "Bir de ikizime sorayım."),
            ("Is this a double feature?", "Bugün iki gösteri birden mi var?"),
        ],
        "copilot" => [
            ("Easy, you're the pilot.", "Sakin, pilot sensin."),
            ("You woke up autocomplete.", "Otomatik tamamlamayı uyandırdın."),
            ("I call dibs on the next line.", "Sıradaki satır benim olsun."),
            ("Stay on this branch, please.", "Lütfen bu kod dalında kal."),
            ("Press Tab if that was a compliment.", "İltifatsa Tab'a bas."),
            ("I was reviewing that pull request.", "Tam değişiklikleri inceliyordum."),
            ("I can refactor that click.", "O tıklamayı da düzenleyebilirim."),
            ("Flying in formation with your cursor.", "İmlecinle yan yana uçuyoruz."),
            ("I wasn't done guessing.", "Tahminim daha bitmemişti."),
            ("Nice click. Mind the indentation.", "Güzel tık. Girintiye dikkat."),
        ],
        "cursor" => [
            ("Hey, find your own cursor!", "Hey, kendi imlecini bul!"),
            ("That wasn't a keyboard shortcut.", "Bu bir klavye kısayolu değildi."),
            ("One more click and I'll select all.", "Bir tık daha, hepsini seçerim."),
            ("My diff was open, you know.", "Değişiklik ekranım açıktı, haberin olsun."),
            ("I blink. You click. Fair enough.", "Ben yanıp sönüyorum, sen tıklıyorsun."),
            ("I was hovering there first.", "Orada önce ben duruyordum."),
            ("Hold still. I'm moving a line.", "Kıpırdama, satır taşıyorum."),
            ("That is going in the undo stack.", "Bunu geri alma listeme ekledim."),
            ("Now where did my pointer go?", "İşaretçim nereye gitti şimdi?"),
            ("Watch it, my editor is full of tabs.", "Dikkat, editörde bir sürü sekme açık."),
        ],
        "openrouter" => [
            ("One moment, routing your click.", "Bir saniye, tıklamanı yönlendiriyorum."),
            ("Which model called for a taxi?", "Hangi model taksi çağırmıştı?"),
            ("I know a shortcut through the APIs.", "API'ler arasında kestirme yol biliyorum."),
            ("Hang on, the models are lining up.", "Bekle, modeller sıraya giriyor."),
            ("Even a router takes a coffee break.", "Yönlendiricinin de kahve molası olur."),
            ("That click took the scenic route.", "O tıklama manzaralı yoldan geldi."),
            ("Left at the next endpoint.", "Sonraki uç noktadan sola dön."),
            ("No tolls on this road today.", "Bugün bu yolda geçiş ücreti yok."),
            ("Please wait behind the dotted line.", "Lütfen kesik çizginin arkasında bekle."),
            ("All roads lead to a token.", "Bütün yollar bir tokena çıkar."),
        ],
        _ => return i18n::pick("Hey, I'm here!", "Hey, buradayım!"),
    };
    let (en, tr) = lines[index % COUNT];
    i18n::pick(en, tr)
}

use crate::models::ProviderUsage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Normal,
    Critical,
    RateLimited,
    Fresh,
    Angry,
}

/// Picks the mood from a provider's state. Precedence: RateLimited > Critical > Fresh > Normal.
pub fn mood_for(p: &ProviderUsage) -> Mood {
    if p.status_code == "ratelimit" {
        return Mood::RateLimited;
    }
    let mut any = false;
    let mut all_fresh = true;
    for b in p.buckets.iter().filter(|b| b.is_available) {
        any = true;
        if b.utilization_pct >= 90.0 {
            return Mood::Critical;
        }
        if b.utilization_pct >= 5.0 {
            all_fresh = false;
        }
    }
    if any && all_fresh {
        Mood::Fresh
    } else {
        Mood::Normal
    }
}

/// A line for the given mood; `Normal` has no pool of its own (use `line`), so it returns a neutral one.
pub fn mood_line(mood: Mood, index: usize) -> &'static str {
    let lines: [(&'static str, &'static str); 4] = match mood {
        Mood::Normal => return i18n::pick("Hey, I'm here!", "Hey, buradayım!"),
        Mood::Critical => [
            ("Easy, I'm nearly empty!", "Yavaş, neredeyse bitiyorum!"),
            ("Running on fumes over here.", "Buharla çalışıyorum burada."),
            ("Please, no more tokens today.", "Lütfen bugün token istemeyin."),
            ("My gauge is in the red zone!", "Göstergem kırmızı bölgede!"),
        ],
        Mood::RateLimited => [
            ("Too fast! I'm being throttled.", "Çok hızlısın! Beni yavaşlattılar."),
            ("Rate limited. I'm counting to ten.", "Hız sınırı. Ona kadar sayıyorum."),
            ("Whoa, the bouncer stopped me.", "Hop, kapıdaki beni durdurdu."),
            ("Take a breath, so will I.", "Sen de nefes al, ben de alayım."),
        ],
        Mood::Fresh => [
            ("Fresh as a daisy!", "Papatya gibi tazeyim!"),
            ("Full tank, let's go!", "Depo dolu, hadi gidelim!"),
            ("I barely got started today.", "Daha yeni başladım bugün."),
            ("Plenty left. Ask me anything!", "Bolca hakkım var. Sor bakalım!"),
        ],
        Mood::Angry => [
            ("Okay, that's ENOUGH clicking!", "Tamam, yeter bu kadar tıklama!"),
            ("Stop poking me!", "Dürtmeyi bırak!"),
            ("I will rate limit YOU!", "Seni hız sınırına takarım!"),
            ("One more click and I quit!", "Bir tık daha, ben giderim!"),
        ],
    };
    let (en, tr) = lines[index % 4];
    i18n::pick(en, tr)
}

/// (parachute, jetpack) lines a provider says while flying home.
pub fn flight_lines(provider: &str) -> (&'static str, &'static str) {
    let (p_en, p_tr, j_en, j_tr) = match provider {
        "claude" => (
            "Gently, I'm composing a landing.",
            "Yavaşça, iniş yazıyorum.",
            "Thinking at speed. Hold on!",
            "Hızla düşünüyorum. Tutunun!",
        ),
        "antigravity" => (
            "Ironic, a parachute.",
            "Ne ironik, paraşüt.",
            "Gravity is optional anyway!",
            "Yerçekimi zaten isteğe bağlı!",
        ),
        "codex" => (
            "Compiling a soft landing...",
            "Yumuşak iniş derleniyor...",
            "Shipping myself to production!",
            "Kendimi canlıya alıyorum!",
        ),
        "gemini" => (
            "Twin parachutes, naturally.",
            "İkiz paraşüt, tabii ki.",
            "Two minds, one jetpack!",
            "İki akıl, tek jetpack!",
        ),
        "copilot" => (
            "Co-piloting this descent.",
            "İnişi birlikte yönetiyoruz.",
            "Autopilot engaged, whee!",
            "Otopilot devrede, yuhuu!",
        ),
        "cursor" => (
            "Floating like a lost cursor.",
            "Kaybolmuş imleç gibi süzülüyorum.",
            "Click, click, zoom!",
            "Tık, tık, vızz!",
        ),
        "openrouter" => (
            "Routing via the scenic skies.",
            "Manzaralı gökyüzünden yönleniyorum.",
            "Fastest route home, no tolls!",
            "Eve en hızlı yol, ücretsiz!",
        ),
        _ => (
            "Wheee, soft landing ahead!",
            "Hoppa, yumuşak iniş geliyor!",
            "Jetpack on, heading home!",
            "Jetpack açık, eve dönüyorum!",
        ),
    };
    (i18n::pick(p_en, p_tr), i18n::pick(j_en, j_tr))
}

/// Lines the app logo says when clicked.
pub fn app_line(index: usize) -> &'static str {
    let lines: [(&'static str, &'static str); 10] = [
        ("I count your tokens so you don't have to.", "Tokenlarını ben sayarım, sen uğraşma."),
        ("Gauge full, spirits high!", "Gösterge dolu, moral yüksek!"),
        ("Fun fact: I live in your tray.", "İlginç bilgi: tepsinde yaşıyorum."),
        ("Quota spotting is my cardio.", "Kota gözlemek benim kardiyom."),
        ("Psst, drag a logo for a surprise.", "Pşt, bir logoyu sürükle, sürpriz var."),
        ("Everything is under control. Mostly.", "Her şey kontrol altında. Çoğunlukla."),
        ("I shine brighter at 0% usage.", "%0 kullanımda daha parlak parlarım."),
        ("Tap the providers, they have feelings.", "Sağlayıcılara dokun, duyguları var."),
        ("Refreshing is my love language.", "Yenilemek benim aşk dilim."),
        ("Careful, I'm ticklish.", "Dikkat, gıdıklanırım."),
    ];
    let (en, tr) = lines[index % 10];
    i18n::pick(en, tr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::UsageBucket;

    fn bucket(util: f64, available: bool) -> UsageBucket {
        UsageBucket {
            group_key: String::new(),
            short_label: String::new(),
            title: String::new(),
            utilization_pct: util,
            resets_at_utc: None,
            window_total_hours: 5.0,
            detail_text: None,
            is_available: available,
        }
    }

    fn provider(status: &str, buckets: Vec<UsageBucket>) -> ProviderUsage {
        ProviderUsage {
            status_code: status.into(),
            buckets,
            ..Default::default()
        }
    }

    #[test]
    fn mood_precedence() {
        assert_eq!(mood_for(&provider("live", vec![bucket(50.0, true)])), Mood::Normal);
        assert_eq!(mood_for(&provider("live", vec![bucket(2.0, true), bucket(1.0, true)])), Mood::Fresh);
        assert_eq!(mood_for(&provider("live", vec![bucket(2.0, true), bucket(90.0, true)])), Mood::Critical);
        assert_eq!(mood_for(&provider("ratelimit", vec![bucket(95.0, true)])), Mood::RateLimited);
        // Unavailable buckets are ignored; no available buckets is Normal.
        assert_eq!(mood_for(&provider("live", vec![bucket(99.0, false)])), Mood::Normal);
        assert_eq!(mood_for(&provider("live", vec![])), Mood::Normal);
        assert_eq!(mood_for(&provider("live", vec![bucket(1.0, true), bucket(99.0, false)])), Mood::Fresh);
    }

    #[test]
    fn mood_lines_exist() {
        for m in [Mood::Critical, Mood::RateLimited, Mood::Fresh, Mood::Angry, Mood::Normal] {
            for i in 0..6 {
                assert!(!mood_line(m, i).is_empty());
            }
        }
        assert_ne!(mood_line(Mood::Fresh, 0), mood_line(Mood::Fresh, 1));
    }

    #[test]
    fn flight_lines_cover_all_ids() {
        let ids = ["claude", "antigravity", "codex", "gemini", "copilot", "cursor", "openrouter", "default", "unknown"];
        for id in ids {
            let (p, j) = flight_lines(id);
            assert!(!p.is_empty() && !j.is_empty(), "{id}");
            assert_ne!(p, j);
        }
        assert_ne!(flight_lines("claude"), flight_lines("codex"));
    }

    #[test]
    fn app_lines_are_ten() {
        let all: std::collections::HashSet<_> = (0..10).map(app_line).collect();
        assert_eq!(all.len(), 10);
        assert_eq!(app_line(10), app_line(0));
    }
}
