//! Curated one-tap Per-App Proxy presets modeled after FlClash / NekoBox / SagerNet.
//!
//! Provides two zero-friction workflows:
//! - **Smart Proxy (`select_recommended_proxy_packages`)**: selects installed overseas / Google / AI /
//!   global social, streaming, browser, and developer apps (paired with Allowlist mode).
//! - **Bypass China (`select_china_bypass_packages`)**: selects installed mainland China domestic,
//!   banking, government, and OEM apps (paired with Disallowlist mode).

use cm_types::InstalledAppInfo;

pub const SELF_PACKAGE_NAME: &str = "io.github.nix18.clashmacaron";

const RECOMMENDED_PROXY_EXACT: &[&str] = &[
    // Google Play & Core Services
    "com.google.android.gms",
    "com.google.android.gsf",
    "com.android.vending",
    "com.google.android.youtube",
    "com.google.android.gm",
    "com.google.android.googlequicksearchbox",
    "com.google.android.calendar",
    "com.google.android.keep",
    "com.google.android.play.games",
    "com.google.android.inputmethod.latin",
    // Browsers
    "com.android.chrome",
    "com.chrome.beta",
    "com.chrome.dev",
    "com.chrome.canary",
    "org.chromium.chrome",
    "org.mozilla.firefox",
    "org.mozilla.firefox_beta",
    "org.mozilla.fenix",
    "com.brave.browser",
    "com.microsoft.emmx",
    "com.opera.browser",
    "com.vivaldi.browser",
    "com.duckduckgo.mobile.android",
    // AI & Knowledge / Dev / Productivity
    "com.openai.chatgpt",
    "com.anthropic.claude",
    "ai.perplexity.app.android",
    "com.poe.android",
    "ai.x.grok",
    "com.microsoft.copilot",
    "com.microsoft.bing",
    "com.microsoft.teams",
    "com.microsoft.office.outlook",
    "com.microsoft.skydrive",
    "com.github.android",
    "notion.id",
    "com.slack",
    "com.dropbox.android",
    "md.obsidian",
    "com.todoist",
    "com.evernote",
    "com.figma.mirror",
    "com.canva.editor",
    "com.duolingo",
    "com.termux",
    "org.fdroid.fdroid",
    "com.aurora.store",
    "com.apkpure.aegon",
    // Social & Messaging (Overseas)
    "org.telegram.messenger",
    "org.telegram.messenger.web",
    "org.telegram.plus",
    "tw.nekomimi.nekogram",
    "nekox.messenger",
    "xyz.nextalone.nagram",
    "com.twitter.android",
    "com.discord",
    "com.instagram.android",
    "com.instagram.barcelona",
    "com.whatsapp",
    "com.whatsapp.w4b",
    "com.facebook.katana",
    "com.facebook.orca",
    "com.facebook.lite",
    "com.reddit.frontpage",
    "jp.naver.line.android",
    "org.thoughtcrime.securesms",
    "com.snapchat.android",
    "xyz.blueskyweb.app",
    "com.linkedin.android",
    "com.pinterest",
    "com.tumblr",
    "com.quora.android",
    "com.medium.reader",
    "com.viber.voip",
    "com.kakao.talk",
    "com.zhiliaoapp.musically",
    "com.ss.android.ugc.trill",
    // Media, Streaming, News, Gaming & Finance (Overseas)
    "com.spotify.music",
    "com.netflix.mediaclient",
    "com.disney.disneyplus",
    "com.amazon.avod.thirdpartyclient",
    "com.amazon.mShop.android.shopping",
    "com.amazon.kindle",
    "com.hbo.hbonow",
    "com.wbd.stream",
    "tv.twitch.android.app",
    "com.soundcloud.android",
    "com.apple.android.music",
    "com.valvesoftware.android.steam.community",
    "com.valvesoftware.steamlink",
    "com.epicgames.portal",
    "com.roblox.client",
    "jp.pxv.android",
    "com.bstar.intl",
    "org.wikipedia",
    "com.bbc.news",
    "com.nytimes.android",
    "com.wsj.android",
    "com.bloomberg.android.plus",
    "com.paypal.android.p2pmobile",
    "com.coinbase.android",
    "com.binance.dev",
    "com.okinc.okex.gp",
    "com.bybit.app",
    "com.bitget.exchange",
    "com.tradingview.tradingviewapp",
    "com.cloudflare.onedotonedotonedotone",
    "com.tailscale.ipn",
];

const RECOMMENDED_PROXY_PREFIXES: &[&str] = &[
    "com.google.android.apps.youtube",
    "com.google.android.apps.maps",
    "com.google.android.apps.docs",
    "com.google.android.apps.photos",
    "com.google.android.apps.bard",
    "com.google.android.apps.translate",
    "com.google.android.apps.podcasts",
    "com.google.android.apps.meetings",
    "com.google.android.apps.tachyon",
    "com.google.android.apps.books",
    "com.google.android.apps.magazines",
    "com.google.android.apps.authenticator",
    "com.google.android.apps.dynamite",
    "com.google.android.apps.subscriptions",
    "com.google.android.apps.chromecast",
    "org.telegram.",
    "com.twitter.",
    "com.discord.",
    "com.openai.",
    "com.anthropic.",
    "ai.perplexity.",
    "com.instagram.",
    "com.facebook.",
    "com.reddit.",
    "com.spotify.",
    "com.netflix.",
    "com.supercell.",
    "com.nianticlabs.",
];

const CHINA_EXACT: &[&str] = &[
    "com.eg.android.AlipayGphone",
    "me.ele",
    "com.autonavi.minimap",
    "com.xingin.xhs",
    "com.dragon.read",
    "com.lemon.lv",
    "com.larus.nova",
    "com.xunmeng.pinduoduo",
    "tv.danmaku.bili",
    "com.smile.gifmaker",
    "com.Qunar",
    "com.MobileTicket",
    "com.sf.activity",
    "com.moji.mjweather",
    "cmb.pb",
    "com.android.bankabc",
    "com.deepseek.chat",
    "com.moonshot.kimichat",
    "com.quark.browser",
    "com.ucmobile",
    "com.UCMobile",
    "com.sdu.didi.psnger",
    "com.didiglobal.passenger",
];

const CHINA_PREFIXES: &[&str] = &[
    "cn.",
    "com.tencent.",
    "com.alibaba.",
    "com.taobao.",
    "com.tmall.",
    "com.alipay.",
    "com.cainiao.",
    "com.youku.",
    "com.eleme.",
    "com.ss.android.ugc.aweme",
    "com.ss.android.article.",
    "com.ss.android.lark",
    "com.baidu.",
    "com.sina.",
    "com.weibo.",
    "com.zhihu.",
    "com.jingdong.",
    "com.jd.",
    "com.sankuai.",
    "com.dianping.",
    "com.sdu.didi.",
    "com.bilibili.",
    "com.netease.",
    "com.kugou.",
    "com.kuwo.",
    "com.ximalaya.",
    "com.qiyi.",
    "com.iqiyi.",
    "com.hunantv.",
    "com.kuaishou.",
    "com.douban.",
    "com.ctrip.",
    "com.wps.",
    "com.kingsoft.",
    "com.iflytek.",
    "com.sogou.",
    "com.sohu.",
    "com.360.",
    "com.qihoo.",
    "com.unionpay",
    "com.icbc",
    "com.ccb.",
    "com.chinamworld.",
    "com.bankcomm.",
    "com.boc.",
    "com.psbc.",
    "com.pingan.",
    "com.citiccard.",
    "com.cebbank.",
    "com.cib.",
    "com.spdb.",
    "com.hxb.",
    "com.cmbc.",
    "com.zhipuai.",
    "com.mihoyo.",
    "com.hypergryph.",
    "com.kurogame.",
    "com.lilithgame.",
    "com.miui.",
    "com.xiaomi.",
    "com.huawei.",
    "com.hihonor.",
    "com.oppo.",
    "com.coloros.",
    "com.heytap.",
    "com.vivo.",
    "com.bbk.",
    "com.meizu.",
];

const CHINA_LABEL_KEYWORDS: &[&str] = &[
    "银行",
    "农信",
    "信用社",
    "云闪付",
    "支付宝",
    "微信",
    "政务",
    "医保",
    "税务",
    "交管12123",
    "个人所得税",
    "铁路12306",
    "掌上营业厅",
    "中国移动",
    "中国联通",
    "中国电信",
];

/// Returns `true` if `package_name` belongs to the curated overseas/Google/AI/global proxy app set.
pub fn is_recommended_proxy_app(package_name: &str) -> bool {
    let pkg = package_name.trim();
    if pkg.is_empty() || pkg == SELF_PACKAGE_NAME {
        return false;
    }
    if RECOMMENDED_PROXY_EXACT.contains(&pkg) {
        return true;
    }
    RECOMMENDED_PROXY_PREFIXES
        .iter()
        .any(|prefix| pkg.starts_with(prefix))
}

/// Returns `true` if the app matches curated mainland China domestic, banking, government, or OEM rules.
pub fn is_china_domestic_app(package_name: &str, label: &str) -> bool {
    let pkg = package_name.trim();
    if pkg.is_empty() || pkg == SELF_PACKAGE_NAME || is_recommended_proxy_app(pkg) {
        return false;
    }
    if CHINA_EXACT.contains(&pkg) || CHINA_PREFIXES.iter().any(|prefix| pkg.starts_with(prefix)) {
        return true;
    }
    let trimmed_label = label.trim();
    !trimmed_label.is_empty()
        && CHINA_LABEL_KEYWORDS
            .iter()
            .any(|kw| trimmed_label.contains(kw))
}

/// Selects all installed apps recommended for proxying (for Allowlist mode).
pub fn select_recommended_proxy_packages(apps: &[InstalledAppInfo]) -> Vec<String> {
    let mut selected: Vec<String> = apps
        .iter()
        .filter(|app| is_recommended_proxy_app(&app.package_name))
        .map(|app| app.package_name.clone())
        .collect();
    selected.sort();
    selected.dedup();
    selected
}

/// Selects all installed mainland China domestic / banking / OEM apps to bypass (for Disallowlist mode).
pub fn select_china_bypass_packages(apps: &[InstalledAppInfo]) -> Vec<String> {
    let mut selected: Vec<String> = apps
        .iter()
        .filter(|app| is_china_domestic_app(&app.package_name, &app.label))
        .map(|app| app.package_name.clone())
        .collect();
    selected.sort();
    selected.dedup();
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pkg: &str, label: &str, is_system: bool) -> InstalledAppInfo {
        InstalledAppInfo::from_package_and_label(pkg, label, is_system)
    }

    #[test]
    fn recommended_proxy_preset_matches_overseas_and_google_and_excludes_self_and_cn() {
        let apps = vec![
            app(SELF_PACKAGE_NAME, "Clash Macaron Android", false),
            app("com.google.android.gms", "Google Play services", true),
            app("com.android.vending", "Google Play Store", true),
            app("org.telegram.messenger", "Telegram", false),
            app("com.openai.chatgpt", "ChatGPT", false),
            app("com.ss.android.ugc.trill", "TikTok", false),
            app("com.ss.android.ugc.aweme", "抖音", false),
            app("com.tencent.mm", "微信", false),
            app("com.bstar.intl", "Bilibili Global", false),
            app("tv.danmaku.bili", "哔哩哔哩", false),
        ];

        let selected = select_recommended_proxy_packages(&apps);
        assert!(selected.contains(&"com.google.android.gms".to_string()));
        assert!(selected.contains(&"com.android.vending".to_string()));
        assert!(selected.contains(&"org.telegram.messenger".to_string()));
        assert!(selected.contains(&"com.openai.chatgpt".to_string()));
        assert!(selected.contains(&"com.ss.android.ugc.trill".to_string()));
        assert!(selected.contains(&"com.bstar.intl".to_string()));
        assert!(!selected.contains(&SELF_PACKAGE_NAME.to_string()));
        assert!(!selected.contains(&"com.ss.android.ugc.aweme".to_string()));
        assert!(!selected.contains(&"com.tencent.mm".to_string()));
        assert!(!selected.contains(&"tv.danmaku.bili".to_string()));
    }

    #[test]
    fn china_bypass_preset_matches_domestic_and_regional_banks_without_catching_overseas() {
        let apps = vec![
            app(SELF_PACKAGE_NAME, "Clash Macaron Android", false),
            app("com.tencent.mm", "微信", false),
            app("com.eg.android.AlipayGphone", "支付宝", false),
            app("com.ss.android.ugc.aweme", "抖音", false),
            app("com.ss.android.ugc.trill", "TikTok", false),
            app("com.regional.citybank.app", "宁波银行", false),
            app("com.twitter.android", "X", false),
            app("com.google.android.youtube", "YouTube", false),
        ];

        let bypassed = select_china_bypass_packages(&apps);
        assert!(bypassed.contains(&"com.tencent.mm".to_string()));
        assert!(bypassed.contains(&"com.eg.android.AlipayGphone".to_string()));
        assert!(bypassed.contains(&"com.ss.android.ugc.aweme".to_string()));
        assert!(bypassed.contains(&"com.regional.citybank.app".to_string()));
        assert!(!bypassed.contains(&SELF_PACKAGE_NAME.to_string()));
        assert!(!bypassed.contains(&"com.ss.android.ugc.trill".to_string()));
        assert!(!bypassed.contains(&"com.twitter.android".to_string()));
        assert!(!bypassed.contains(&"com.google.android.youtube".to_string()));
    }
}
