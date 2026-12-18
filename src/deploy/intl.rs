#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocaleChoice {
    pub name: &'static str,
    pub tag: &'static str,
    pub language_id: u16,
    pub default_keyboard: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardChoice {
    pub name: &'static str,
    pub id: u32,
    pub language_id: u16,
}

impl KeyboardChoice {
    pub fn default_language_id(&self) -> u16 {
        return self.language_id;
    }
}

pub const LOCALES: &[LocaleChoice] = &[
    LocaleChoice { name: "Afrikaans (South Africa)", tag: "af-ZA", language_id: 0x0436, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Albanian (Albania)", tag: "sq-AL", language_id: 0x041C, default_keyboard: Some(0x0000041C) },
    LocaleChoice { name: "Amharic (Ethiopia)", tag: "am-ET", language_id: 0x045E, default_keyboard: None },
    LocaleChoice { name: "Arabic (Saudi Arabia)", tag: "ar-SA", language_id: 0x0401, default_keyboard: Some(0x00000401) },
    LocaleChoice { name: "Armenian (Armenia)", tag: "hy-AM", language_id: 0x042B, default_keyboard: Some(0x0002042B) },
    LocaleChoice { name: "Assamese (India)", tag: "as-IN", language_id: 0x044D, default_keyboard: Some(0x0000044D) },
    LocaleChoice { name: "Azerbaijan", tag: "az-Latn-AZ", language_id: 0x042C, default_keyboard: Some(0x0000042C) },
    LocaleChoice { name: "Bangla (India)", tag: "bn-IN", language_id: 0x0445, default_keyboard: Some(0x00020445) },
    LocaleChoice { name: "Basque (Basque)", tag: "eu-ES", language_id: 0x042D, default_keyboard: Some(0x0000040A) },
    LocaleChoice { name: "Belarusian", tag: "be-BY", language_id: 0x0423, default_keyboard: Some(0x00000423) },
    LocaleChoice { name: "Bosnian (Latin)", tag: "bs-Latn-BA", language_id: 0x141A, default_keyboard: Some(0x0000041A) },
    LocaleChoice { name: "Bulgarian (Bulgaria)", tag: "bg-BG", language_id: 0x0402, default_keyboard: Some(0x00030402) },
    LocaleChoice { name: "Catalan", tag: "ca-ES", language_id: 0x0403, default_keyboard: Some(0x0000040A) },
    LocaleChoice { name: "Cherokee", tag: "chr-CHER-US", language_id: 0x045C, default_keyboard: Some(0x0000045C) },
    LocaleChoice { name: "Chinese (Simplified, China)", tag: "zh-CN", language_id: 0x0804, default_keyboard: None },
    LocaleChoice { name: "Chinese (Traditional, Taiwan)", tag: "zh-TW", language_id: 0x0404, default_keyboard: None },
    LocaleChoice { name: "Croatian (Croatia)", tag: "hr-HR", language_id: 0x041A, default_keyboard: Some(0x0000041A) },
    LocaleChoice { name: "Czech (Czech Republic)", tag: "cs-CZ", language_id: 0x0405, default_keyboard: Some(0x00000405) },
    LocaleChoice { name: "Danish (Denmark)", tag: "da-DK", language_id: 0x0406, default_keyboard: Some(0x00000406) },
    LocaleChoice { name: "Dutch (Netherlands)", tag: "nl-NL", language_id: 0x0413, default_keyboard: Some(0x00020409) },
    LocaleChoice { name: "English (United Kingdom)", tag: "en-GB", language_id: 0x0809, default_keyboard: Some(0x00000809) },
    LocaleChoice { name: "English (United States)", tag: "en-US", language_id: 0x0409, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Estonian (Estonia)", tag: "et-EE", language_id: 0x0425, default_keyboard: Some(0x00000425) },
    LocaleChoice { name: "Filipino", tag: "fil-PH", language_id: 0x0464, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Finnish (Finland)", tag: "fi-FI", language_id: 0x040B, default_keyboard: Some(0x0000040B) },
    LocaleChoice { name: "French (Canada)", tag: "fr-CA", language_id: 0x0C0C, default_keyboard: Some(0x00001009) },
    LocaleChoice { name: "French (France)", tag: "fr-FR", language_id: 0x040C, default_keyboard: Some(0x0000040C) },
    LocaleChoice { name: "Galician", tag: "gl-ES", language_id: 0x0456, default_keyboard: Some(0x0000040A) },
    LocaleChoice { name: "Georgian (Georgia)", tag: "ka-GE", language_id: 0x0437, default_keyboard: Some(0x00010437) },
    LocaleChoice { name: "German (Germany)", tag: "de-DE", language_id: 0x0407, default_keyboard: Some(0x00000407) },
    LocaleChoice { name: "Greek (Greece)", tag: "el-GR", language_id: 0x0408, default_keyboard: Some(0x00000408) },
    LocaleChoice { name: "Gujarati (India)", tag: "gu-IN", language_id: 0x0447, default_keyboard: Some(0x00000447) },
    LocaleChoice { name: "Hebrew (Israel)", tag: "he-IL", language_id: 0x040D, default_keyboard: Some(0x0002040D) },
    LocaleChoice { name: "Hindi (India)", tag: "hi-IN", language_id: 0x0439, default_keyboard: Some(0x00000439) },
    LocaleChoice { name: "Hungarian (Hungary)", tag: "hu-HU", language_id: 0x040E, default_keyboard: Some(0x0000040E) },
    LocaleChoice { name: "Icelandic (Iceland)", tag: "is-IS", language_id: 0x040F, default_keyboard: Some(0x0000040F) },
    LocaleChoice { name: "Indonesian (Indonesia)", tag: "id-ID", language_id: 0x0421, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Irish (Ireland)", tag: "ga-IE", language_id: 0x083C, default_keyboard: Some(0x00001809) },
    LocaleChoice { name: "Italian (Italy)", tag: "it-IT", language_id: 0x0410, default_keyboard: Some(0x00000410) },
    LocaleChoice { name: "Japanese (Japan)", tag: "ja-JP", language_id: 0x0411, default_keyboard: None },
    LocaleChoice { name: "Kannada (India)", tag: "kn-IN", language_id: 0x044B, default_keyboard: Some(0x0000044B) },
    LocaleChoice { name: "Kazakh (Kazakhstan)", tag: "kk-KZ", language_id: 0x043F, default_keyboard: Some(0x0000043F) },
    LocaleChoice { name: "Khmer (Cambodia)", tag: "km-KH", language_id: 0x0453, default_keyboard: Some(0x00000453) },
    LocaleChoice { name: "Konkani (India)", tag: "kok-IN", language_id: 0x0457, default_keyboard: Some(0x00000439) },
    LocaleChoice { name: "Korean (Korea)", tag: "ko-KR", language_id: 0x0412, default_keyboard: None },
    LocaleChoice { name: "Lao (Laos)", tag: "lo-LA", language_id: 0x0454, default_keyboard: Some(0x00000454) },
    LocaleChoice { name: "Latvian (Latvia)", tag: "lv-LV", language_id: 0x0426, default_keyboard: Some(0x00020426) },
    LocaleChoice { name: "Lithuanian (Lithuania)", tag: "lt-LT", language_id: 0x0427, default_keyboard: Some(0x00010427) },
    LocaleChoice { name: "Luxembourgish (Luxembourg)", tag: "lb-LU", language_id: 0x046E, default_keyboard: Some(0x0000046E) },
    LocaleChoice { name: "Macedonian (North Macedonia)", tag: "mk-MK", language_id: 0x042F, default_keyboard: Some(0x0001042F) },
    LocaleChoice { name: "Malay (Malaysia, Brunei, and Singapore)", tag: "ms-MY", language_id: 0x043E, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Malayalam (India)", tag: "ml-IN", language_id: 0x044C, default_keyboard: Some(0x0000044C) },
    LocaleChoice { name: "Maltese (Malta)", tag: "mt-MT", language_id: 0x043A, default_keyboard: Some(0x0000043A) },
    LocaleChoice { name: "Maori (New Zealand)", tag: "mi-NZ", language_id: 0x0481, default_keyboard: Some(0x00000481) },
    LocaleChoice { name: "Marathi (India)", tag: "mr-IN", language_id: 0x044E, default_keyboard: Some(0x0000044E) },
    LocaleChoice { name: "Nepali (Federal Democratic Republic of Nepal)", tag: "ne-NP", language_id: 0x0461, default_keyboard: Some(0x00000461) },
    LocaleChoice { name: "Norwegian, Bokmål (Norway)", tag: "nb-NO", language_id: 0x0414, default_keyboard: Some(0x00000414) },
    LocaleChoice { name: "Norwegian, Nynorsk (Norway)", tag: "nn-NO", language_id: 0x0814, default_keyboard: Some(0x00000414) },
    LocaleChoice { name: "Odia (India)", tag: "or-IN", language_id: 0x0448, default_keyboard: Some(0x00000448) },
    LocaleChoice { name: "Persian", tag: "fa-IR", language_id: 0x0429, default_keyboard: Some(0x00000429) },
    LocaleChoice { name: "Polish (Poland)", tag: "pl-PL", language_id: 0x0415, default_keyboard: Some(0x00000415) },
    LocaleChoice { name: "Portuguese (Brazil)", tag: "pt-BR", language_id: 0x0416, default_keyboard: Some(0x00000416) },
    LocaleChoice { name: "Portuguese (Portugal)", tag: "pt-PT", language_id: 0x0816, default_keyboard: Some(0x00000816) },
    LocaleChoice { name: "Punjabi (India)", tag: "pa-IN", language_id: 0x0446, default_keyboard: Some(0x00000446) },
    LocaleChoice { name: "Quechua (Peru)", tag: "quz-PE", language_id: 0x0C6B, default_keyboard: Some(0x0000080A) },
    LocaleChoice { name: "Romanian (Romania)", tag: "ro-RO", language_id: 0x0418, default_keyboard: Some(0x00010418) },
    LocaleChoice { name: "Russian (Russia)", tag: "ru-RU", language_id: 0x0419, default_keyboard: Some(0x00000419) },
    LocaleChoice { name: "Scottish Gaelic", tag: "gd-GB", language_id: 0x0491, default_keyboard: Some(0x00011809) },
    LocaleChoice { name: "Serbian (Cyrillic, Bosnia and Herzegovina)", tag: "sr-Cyrl-BA", language_id: 0x1C1A, default_keyboard: Some(0x00000C1A) },
    LocaleChoice { name: "Serbian (Cyrillic, Serbia)", tag: "sr-Cyrl-RS", language_id: 0x281A, default_keyboard: Some(0x00000C1A) },
    LocaleChoice { name: "Serbian (Latin, Serbia)", tag: "sr-Latn-RS", language_id: 0x241A, default_keyboard: Some(0x0000081A) },
    LocaleChoice { name: "Slovak (Slovakia)", tag: "sk-SK", language_id: 0x041B, default_keyboard: Some(0x0000041B) },
    LocaleChoice { name: "Slovenian (Slovenia)", tag: "sl-SI", language_id: 0x0424, default_keyboard: Some(0x00000424) },
    LocaleChoice { name: "Spanish (Mexico)", tag: "es-MX", language_id: 0x080A, default_keyboard: Some(0x0000080A) },
    LocaleChoice { name: "Spanish (Spain)", tag: "es-ES", language_id: 0x0C0A, default_keyboard: Some(0x0000040A) },
    LocaleChoice { name: "Swedish (Sweden)", tag: "sv-SE", language_id: 0x041D, default_keyboard: Some(0x0000041D) },
    LocaleChoice { name: "Tamil (India)", tag: "ta-IN", language_id: 0x0449, default_keyboard: Some(0x00020449) },
    LocaleChoice { name: "Tatar (Russia)", tag: "tt-RU", language_id: 0x0444, default_keyboard: Some(0x00010444) },
    LocaleChoice { name: "Telugu (India)", tag: "te-IN", language_id: 0x044A, default_keyboard: Some(0x0000044A) },
    LocaleChoice { name: "Thai (Thailand)", tag: "th-TH", language_id: 0x041E, default_keyboard: Some(0x0000041E) },
    LocaleChoice { name: "Turkish (Türkiye)", tag: "tr-TR", language_id: 0x041F, default_keyboard: Some(0x0000041F) },
    LocaleChoice { name: "Ukrainian (Ukraine)", tag: "uk-UA", language_id: 0x0422, default_keyboard: Some(0x00020422) },
    LocaleChoice { name: "Urdu", tag: "ur-PK", language_id: 0x0420, default_keyboard: Some(0x00000420) },
    LocaleChoice { name: "Uyghur", tag: "ug-CN", language_id: 0x0480, default_keyboard: Some(0x00010480) },
    LocaleChoice { name: "Uzbek (Latin)", tag: "uz-Latn-UZ", language_id: 0x0443, default_keyboard: Some(0x00000409) },
    LocaleChoice { name: "Valencian", tag: "ca-ES-valencia", language_id: 0x0803, default_keyboard: Some(0x0000040A) },
    LocaleChoice { name: "Vietnamese", tag: "vi-VN", language_id: 0x042A, default_keyboard: None },
    LocaleChoice { name: "Welsh (Great Britain)", tag: "cy-GB", language_id: 0x0452, default_keyboard: Some(0x00000452) },
];

pub const KEYBOARDS: &[KeyboardChoice] = &[
    KeyboardChoice { name: "ADLaM", id: 0x00140C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Albanian", id: 0x0000041C, language_id: 0x041C },
    KeyboardChoice { name: "Arabic (101)", id: 0x00000401, language_id: 0x0401 },
    KeyboardChoice { name: "Arabic (102)", id: 0x00010401, language_id: 0x0401 },
    KeyboardChoice { name: "Arabic (102) AZERTY", id: 0x00020401, language_id: 0x0401 },
    KeyboardChoice { name: "Armenian Eastern (Legacy)", id: 0x0000042B, language_id: 0x042B },
    KeyboardChoice { name: "Armenian Phonetic", id: 0x0002042B, language_id: 0x042B },
    KeyboardChoice { name: "Armenian Typewriter", id: 0x0003042B, language_id: 0x042B },
    KeyboardChoice { name: "Armenian Western (Legacy)", id: 0x0001042B, language_id: 0x042B },
    KeyboardChoice { name: "Assamese - INSCRIPT", id: 0x0000044D, language_id: 0x044D },
    KeyboardChoice { name: "Azerbaijani (Standard)", id: 0x0001042C, language_id: 0x042C },
    KeyboardChoice { name: "Azerbaijani Cyrillic", id: 0x0000082C, language_id: 0x082C },
    KeyboardChoice { name: "Azerbaijani Latin", id: 0x0000042C, language_id: 0x042C },
    KeyboardChoice { name: "Bangla", id: 0x00000445, language_id: 0x0445 },
    KeyboardChoice { name: "Bangla - INSCRIPT", id: 0x00020445, language_id: 0x0445 },
    KeyboardChoice { name: "Bangla - INSCRIPT (Legacy)", id: 0x00010445, language_id: 0x0445 },
    KeyboardChoice { name: "Bashkir", id: 0x0000046D, language_id: 0x046D },
    KeyboardChoice { name: "Belarusian", id: 0x00000423, language_id: 0x0423 },
    KeyboardChoice { name: "Belgian (Comma)", id: 0x0001080C, language_id: 0x080C },
    KeyboardChoice { name: "Belgian (Period)", id: 0x00000813, language_id: 0x0813 },
    KeyboardChoice { name: "Belgian French", id: 0x0000080C, language_id: 0x080C },
    KeyboardChoice { name: "Bosnian (Cyrillic)", id: 0x0000201A, language_id: 0x201A },
    KeyboardChoice { name: "Buginese", id: 0x000B0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Bulgarian", id: 0x00030402, language_id: 0x0402 },
    KeyboardChoice { name: "Bulgarian (Latin)", id: 0x00010402, language_id: 0x0402 },
    KeyboardChoice { name: "Bulgarian (Phonetic Traditional)", id: 0x00040402, language_id: 0x0402 },
    KeyboardChoice { name: "Bulgarian (Phonetic)", id: 0x00020402, language_id: 0x0402 },
    KeyboardChoice { name: "Bulgarian (Typewriter)", id: 0x00000402, language_id: 0x0402 },
    KeyboardChoice { name: "Canadian French", id: 0x00001009, language_id: 0x0C0C },
    KeyboardChoice { name: "Canadian French (Legacy)", id: 0x00000C0C, language_id: 0x0C0C },
    KeyboardChoice { name: "Canadian Multilingual Standard", id: 0x00011009, language_id: 0x1009 },
    KeyboardChoice { name: "Central Atlas Tamazight", id: 0x0000085F, language_id: 0x085F },
    KeyboardChoice { name: "Central Kurdish", id: 0x00000492, language_id: 0x0492 },
    KeyboardChoice { name: "Cherokee Nation", id: 0x0000045C, language_id: 0x045C },
    KeyboardChoice { name: "Cherokee Phonetic", id: 0x0001045C, language_id: 0x045C },
    KeyboardChoice { name: "Chinese (Simplified) - US", id: 0x00000804, language_id: 0x0804 },
    KeyboardChoice { name: "Chinese (Simplified, Singapore) - US", id: 0x00001004, language_id: 0x1004 },
    KeyboardChoice { name: "Chinese (Traditional) - US", id: 0x00000404, language_id: 0x0404 },
    KeyboardChoice { name: "Chinese (Traditional, Hong Kong S.A.R.) - US", id: 0x00000C04, language_id: 0x0C04 },
    KeyboardChoice { name: "Chinese (Traditional, Macao S.A.R.) - US", id: 0x00001404, language_id: 0x1404 },
    KeyboardChoice { name: "Czech", id: 0x00000405, language_id: 0x0405 },
    KeyboardChoice { name: "Czech (QWERTY)", id: 0x00010405, language_id: 0x0405 },
    KeyboardChoice { name: "Czech Programmers", id: 0x00020405, language_id: 0x0405 },
    KeyboardChoice { name: "Danish", id: 0x00000406, language_id: 0x0406 },
    KeyboardChoice { name: "Devanagari - INSCRIPT", id: 0x00000439, language_id: 0x0439 },
    KeyboardChoice { name: "Divehi Phonetic", id: 0x00000465, language_id: 0x0465 },
    KeyboardChoice { name: "Divehi Typewriter", id: 0x00010465, language_id: 0x0465 },
    KeyboardChoice { name: "Dutch", id: 0x00000413, language_id: 0x0413 },
    KeyboardChoice { name: "Dzongkha", id: 0x00000C51, language_id: 0x0C51 },
    KeyboardChoice { name: "English (India)", id: 0x00004009, language_id: 0x4009 },
    KeyboardChoice { name: "Estonian", id: 0x00000425, language_id: 0x0425 },
    KeyboardChoice { name: "Faeroese", id: 0x00000438, language_id: 0x0438 },
    KeyboardChoice { name: "Finnish", id: 0x0000040B, language_id: 0x040B },
    KeyboardChoice { name: "Finnish with Sami", id: 0x0001083B, language_id: 0x083B },
    KeyboardChoice { name: "French", id: 0x0000040C, language_id: 0x040C },
    KeyboardChoice { name: "Futhark", id: 0x00120C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Georgian (Ergonomic)", id: 0x00020437, language_id: 0x0437 },
    KeyboardChoice { name: "Georgian (Legacy)", id: 0x00000437, language_id: 0x0437 },
    KeyboardChoice { name: "Georgian (MES)", id: 0x00030437, language_id: 0x0437 },
    KeyboardChoice { name: "Georgian (Old Alphabets)", id: 0x00040437, language_id: 0x0437 },
    KeyboardChoice { name: "Georgian (QWERTY)", id: 0x00010437, language_id: 0x0437 },
    KeyboardChoice { name: "German", id: 0x00000407, language_id: 0x0407 },
    KeyboardChoice { name: "German (IBM)", id: 0x00010407, language_id: 0x0407 },
    KeyboardChoice { name: "Gothic", id: 0x000C0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Greek", id: 0x00000408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek (220)", id: 0x00010408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek (220) Latin", id: 0x00030408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek (319)", id: 0x00020408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek (319) Latin", id: 0x00040408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek Latin", id: 0x00050408, language_id: 0x0408 },
    KeyboardChoice { name: "Greek Polytonic", id: 0x00060408, language_id: 0x0408 },
    KeyboardChoice { name: "Greenlandic", id: 0x0000046F, language_id: 0x046F },
    KeyboardChoice { name: "Guarani", id: 0x00000474, language_id: 0x0474 },
    KeyboardChoice { name: "Gujarati", id: 0x00000447, language_id: 0x0447 },
    KeyboardChoice { name: "Hausa", id: 0x00000468, language_id: 0x0468 },
    KeyboardChoice { name: "Hawaiian", id: 0x00000475, language_id: 0x0475 },
    KeyboardChoice { name: "Hebrew", id: 0x0000040D, language_id: 0x040D },
    KeyboardChoice { name: "Hebrew (Standard)", id: 0x0002040D, language_id: 0x040D },
    KeyboardChoice { name: "Hindi Traditional", id: 0x00010439, language_id: 0x0439 },
    KeyboardChoice { name: "Hungarian", id: 0x0000040E, language_id: 0x040E },
    KeyboardChoice { name: "Hungarian 101-key", id: 0x0001040E, language_id: 0x040E },
    KeyboardChoice { name: "Icelandic", id: 0x0000040F, language_id: 0x040F },
    KeyboardChoice { name: "Igbo", id: 0x00000470, language_id: 0x0470 },
    KeyboardChoice { name: "Inuktitut - Latin", id: 0x0000085D, language_id: 0x085D },
    KeyboardChoice { name: "Inuktitut - Naqittaut", id: 0x0001045D, language_id: 0x045D },
    KeyboardChoice { name: "Irish", id: 0x00001809, language_id: 0x083C },
    KeyboardChoice { name: "Italian", id: 0x00000410, language_id: 0x0410 },
    KeyboardChoice { name: "Italian (142)", id: 0x00010410, language_id: 0x0410 },
    KeyboardChoice { name: "Japanese", id: 0x00000411, language_id: 0x0411 },
    KeyboardChoice { name: "Javanese", id: 0x00110C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Kannada", id: 0x0000044B, language_id: 0x044B },
    KeyboardChoice { name: "Kazakh", id: 0x0000043F, language_id: 0x043F },
    KeyboardChoice { name: "Khmer", id: 0x00000453, language_id: 0x0453 },
    KeyboardChoice { name: "Khmer (NIDA)", id: 0x00010453, language_id: 0x0453 },
    KeyboardChoice { name: "Korean", id: 0x00000412, language_id: 0x0412 },
    KeyboardChoice { name: "Kyrgyz Cyrillic", id: 0x00000440, language_id: 0x0440 },
    KeyboardChoice { name: "Lao", id: 0x00000454, language_id: 0x0454 },
    KeyboardChoice { name: "Latin American", id: 0x0000080A, language_id: 0x080A },
    KeyboardChoice { name: "Latvian", id: 0x00000426, language_id: 0x0426 },
    KeyboardChoice { name: "Latvian (QWERTY)", id: 0x00010426, language_id: 0x0426 },
    KeyboardChoice { name: "Latvian (Standard)", id: 0x00020426, language_id: 0x0426 },
    KeyboardChoice { name: "Lisu (Basic)", id: 0x00070C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Lisu (Standard)", id: 0x00080C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Lithuanian", id: 0x00010427, language_id: 0x0427 },
    KeyboardChoice { name: "Lithuanian IBM", id: 0x00000427, language_id: 0x0427 },
    KeyboardChoice { name: "Lithuanian Standard", id: 0x00020427, language_id: 0x0427 },
    KeyboardChoice { name: "Luxembourgish", id: 0x0000046E, language_id: 0x046E },
    KeyboardChoice { name: "Macedonian", id: 0x0000042F, language_id: 0x042F },
    KeyboardChoice { name: "Macedonian - Standard", id: 0x0001042F, language_id: 0x042F },
    KeyboardChoice { name: "Malayalam", id: 0x0000044C, language_id: 0x044C },
    KeyboardChoice { name: "Maltese 47-Key", id: 0x0000043A, language_id: 0x043A },
    KeyboardChoice { name: "Maltese 48-Key", id: 0x0001043A, language_id: 0x043A },
    KeyboardChoice { name: "Maori", id: 0x00000481, language_id: 0x0481 },
    KeyboardChoice { name: "Marathi", id: 0x0000044E, language_id: 0x044E },
    KeyboardChoice { name: "Mongolian (Mongolian Script)", id: 0x00000850, language_id: 0x0850 },
    KeyboardChoice { name: "Mongolian Cyrillic", id: 0x00000450, language_id: 0x0450 },
    KeyboardChoice { name: "Myanmar (Phonetic order)", id: 0x00010C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Myanmar (Visual order)", id: 0x00130C00, language_id: 0x0C00 },
    KeyboardChoice { name: "N'Ko", id: 0x00090C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Nepali", id: 0x00000461, language_id: 0x0461 },
    KeyboardChoice { name: "New Tai Lue", id: 0x00020C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Norwegian", id: 0x00000414, language_id: 0x0414 },
    KeyboardChoice { name: "Norwegian with Sami", id: 0x0000043B, language_id: 0x043B },
    KeyboardChoice { name: "NZ Aotearoa", id: 0x00001409, language_id: 0x1409 },
    KeyboardChoice { name: "Odia", id: 0x00000448, language_id: 0x0448 },
    KeyboardChoice { name: "Ogham", id: 0x00040C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Ol Chiki", id: 0x000D0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Old Italic", id: 0x000F0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Osage", id: 0x00150C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Osmanya", id: 0x000E0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Pashto (Afghanistan)", id: 0x00000463, language_id: 0x0463 },
    KeyboardChoice { name: "Persian", id: 0x00000429, language_id: 0x0429 },
    KeyboardChoice { name: "Persian (Standard)", id: 0x00050429, language_id: 0x0429 },
    KeyboardChoice { name: "Phags-pa", id: 0x000A0C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Polish (214)", id: 0x00010415, language_id: 0x0415 },
    KeyboardChoice { name: "Polish (Programmers)", id: 0x00000415, language_id: 0x0415 },
    KeyboardChoice { name: "Portuguese", id: 0x00000816, language_id: 0x0816 },
    KeyboardChoice { name: "Portuguese (Brazil ABNT)", id: 0x00000416, language_id: 0x0416 },
    KeyboardChoice { name: "Portuguese (Brazil ABNT2)", id: 0x00010416, language_id: 0x0416 },
    KeyboardChoice { name: "Punjabi", id: 0x00000446, language_id: 0x0446 },
    KeyboardChoice { name: "Romanian (Legacy)", id: 0x00000418, language_id: 0x0418 },
    KeyboardChoice { name: "Romanian (Programmers)", id: 0x00020418, language_id: 0x0418 },
    KeyboardChoice { name: "Romanian (Standard)", id: 0x00010418, language_id: 0x0418 },
    KeyboardChoice { name: "Russian", id: 0x00000419, language_id: 0x0419 },
    KeyboardChoice { name: "Russian (Typewriter)", id: 0x00010419, language_id: 0x0419 },
    KeyboardChoice { name: "Russian - Mnemonic", id: 0x00020419, language_id: 0x0419 },
    KeyboardChoice { name: "Sakha", id: 0x00000485, language_id: 0x0485 },
    KeyboardChoice { name: "Sami Extended Finland-Sweden", id: 0x0002083B, language_id: 0x083B },
    KeyboardChoice { name: "Sami Extended Norway", id: 0x0001043B, language_id: 0x043B },
    KeyboardChoice { name: "Scottish Gaelic", id: 0x00011809, language_id: 0x0491 },
    KeyboardChoice { name: "Serbian (Cyrillic)", id: 0x00000C1A, language_id: 0x281A },
    KeyboardChoice { name: "Serbian (Latin)", id: 0x0000081A, language_id: 0x241A },
    KeyboardChoice { name: "Sesotho sa Leboa", id: 0x0000046C, language_id: 0x046C },
    KeyboardChoice { name: "Setswana", id: 0x00000432, language_id: 0x0432 },
    KeyboardChoice { name: "Sinhala", id: 0x0000045B, language_id: 0x045B },
    KeyboardChoice { name: "Sinhala - Wij 9", id: 0x0001045B, language_id: 0x045B },
    KeyboardChoice { name: "Slovak", id: 0x0000041B, language_id: 0x041B },
    KeyboardChoice { name: "Slovak (QWERTY)", id: 0x0001041B, language_id: 0x041B },
    KeyboardChoice { name: "Slovenian", id: 0x00000424, language_id: 0x0424 },
    KeyboardChoice { name: "Sora", id: 0x00100C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Sorbian Extended", id: 0x0001042E, language_id: 0x042E },
    KeyboardChoice { name: "Sorbian Standard", id: 0x0002042E, language_id: 0x042E },
    KeyboardChoice { name: "Sorbian Standard (Legacy)", id: 0x0000042E, language_id: 0x042E },
    KeyboardChoice { name: "Spanish", id: 0x0000040A, language_id: 0x0C0A },
    KeyboardChoice { name: "Spanish Variation", id: 0x0001040A, language_id: 0x040A },
    KeyboardChoice { name: "Standard", id: 0x0000041A, language_id: 0x041A },
    KeyboardChoice { name: "Swedish", id: 0x0000041D, language_id: 0x041D },
    KeyboardChoice { name: "Swedish with Sami", id: 0x0000083B, language_id: 0x083B },
    KeyboardChoice { name: "Swiss French", id: 0x0000100C, language_id: 0x100C },
    KeyboardChoice { name: "Swiss German", id: 0x00000807, language_id: 0x0807 },
    KeyboardChoice { name: "Syriac", id: 0x0000045A, language_id: 0x045A },
    KeyboardChoice { name: "Syriac Phonetic", id: 0x0001045A, language_id: 0x045A },
    KeyboardChoice { name: "Tai Le", id: 0x00030C00, language_id: 0x0C00 },
    KeyboardChoice { name: "Tajik", id: 0x00000428, language_id: 0x0428 },
    KeyboardChoice { name: "Tamil", id: 0x00000449, language_id: 0x0449 },
    KeyboardChoice { name: "Tamil 99", id: 0x00020449, language_id: 0x0449 },
    KeyboardChoice { name: "Tamil Anjal", id: 0x00030449, language_id: 0x0449 },
    KeyboardChoice { name: "Tatar", id: 0x00010444, language_id: 0x0444 },
    KeyboardChoice { name: "Tatar (Legacy)", id: 0x00000444, language_id: 0x0444 },
    KeyboardChoice { name: "Telugu", id: 0x0000044A, language_id: 0x044A },
    KeyboardChoice { name: "Thai Kedmanee", id: 0x0000041E, language_id: 0x041E },
    KeyboardChoice { name: "Thai Kedmanee (non-ShiftLock)", id: 0x0002041E, language_id: 0x041E },
    KeyboardChoice { name: "Thai Pattachote", id: 0x0001041E, language_id: 0x041E },
    KeyboardChoice { name: "Thai Pattachote (non-ShiftLock)", id: 0x0003041E, language_id: 0x041E },
    KeyboardChoice { name: "Tibetan (PRC)", id: 0x00000451, language_id: 0x0451 },
    KeyboardChoice { name: "Tibetan (PRC) - Updated", id: 0x00010451, language_id: 0x0451 },
    KeyboardChoice { name: "Tifinagh (Basic)", id: 0x0000105F, language_id: 0x105F },
    KeyboardChoice { name: "Tifinagh (Extended)", id: 0x0001105F, language_id: 0x105F },
    KeyboardChoice { name: "Traditional Mongolian (Standard)", id: 0x00010850, language_id: 0x0850 },
    KeyboardChoice { name: "Turkish F", id: 0x0001041F, language_id: 0x041F },
    KeyboardChoice { name: "Turkish Q", id: 0x0000041F, language_id: 0x041F },
    KeyboardChoice { name: "Turkmen", id: 0x00000442, language_id: 0x0442 },
    KeyboardChoice { name: "Ukrainian", id: 0x00000422, language_id: 0x0422 },
    KeyboardChoice { name: "Ukrainian (Enhanced)", id: 0x00020422, language_id: 0x0422 },
    KeyboardChoice { name: "United Kingdom", id: 0x00000809, language_id: 0x0809 },
    KeyboardChoice { name: "United Kingdom Extended", id: 0x00000452, language_id: 0x0452 },
    KeyboardChoice { name: "United States-Dvorak", id: 0x00010409, language_id: 0x0409 },
    KeyboardChoice { name: "United States-Dvorak for left hand", id: 0x00030409, language_id: 0x0409 },
    KeyboardChoice { name: "United States-Dvorak for right hand", id: 0x00040409, language_id: 0x0409 },
    KeyboardChoice { name: "United States-International", id: 0x00020409, language_id: 0x0409 },
    KeyboardChoice { name: "Urdu", id: 0x00000420, language_id: 0x0420 },
    KeyboardChoice { name: "US", id: 0x00000409, language_id: 0x0409 },
    KeyboardChoice { name: "US English Table for IBM Arabic 238_L", id: 0x00050409, language_id: 0x0409 },
    KeyboardChoice { name: "Uyghur", id: 0x00010480, language_id: 0x0480 },
    KeyboardChoice { name: "Uyghur (Legacy)", id: 0x00000480, language_id: 0x0480 },
    KeyboardChoice { name: "Uzbek Cyrillic", id: 0x00000843, language_id: 0x0843 },
    KeyboardChoice { name: "Vietnamese", id: 0x0000042A, language_id: 0x042A },
    KeyboardChoice { name: "Wolof", id: 0x00000488, language_id: 0x0488 },
    KeyboardChoice { name: "Yoruba", id: 0x0000046A, language_id: 0x046A },
];

fn normalize_text(text: &str) -> String {
    return text
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ")
        .to_lowercase();
}

trait Named {
    fn name(&self) -> &'static str;
}

impl Named for LocaleChoice {
    fn name(&self) -> &'static str {
        return self.name;
    }
}

impl Named for KeyboardChoice {
    fn name(&self) -> &'static str {
        return self.name;
    }
}

fn find_by_name<T: Named>(table: &'static [T], name: &str) -> Option<&'static T> {
    let key = normalize_text(name);
    if key.is_empty() {
        return None;
    }
    return table.iter().find(|entry| normalize_text(entry.name()) == key);
}

pub fn find_locale_by_name(name: &str) -> Option<&'static LocaleChoice> {
    return find_by_name(LOCALES, name);
}

pub fn find_locale_by_tag(tag: &str) -> Option<&'static LocaleChoice> {
    let trimmed = tag.trim();
    if trimmed.is_empty() {
        return None;
    }
    return LOCALES
        .iter()
        .find(|entry| entry.tag.eq_ignore_ascii_case(trimmed));
}

pub fn find_keyboard_by_name(name: &str) -> Option<&'static KeyboardChoice> {
    return find_by_name(KEYBOARDS, name);
}

pub fn find_keyboard_by_id(id: u32) -> Option<&'static KeyboardChoice> {
    return KEYBOARDS.iter().find(|entry| entry.id == id);
}

pub fn keyboard_index_by_id(id: u32) -> Option<usize> {
    return KEYBOARDS.iter().position(|entry| entry.id == id);
}

pub fn is_locale_tag(entry: &str) -> bool {
    let mut parts = entry.split('-');
    let Some(language) = parts.next() else {
        return false;
    };
    if language.len() < 2
        || language.len() > 8
        || !language.chars().all(|ch| ch.is_ascii_alphabetic())
    {
        return false;
    }
    let mut subtags = 0usize;
    for subtag in parts {
        if subtag.is_empty()
            || subtag.len() > 8
            || !subtag.chars().all(|ch| ch.is_ascii_alphanumeric())
        {
            return false;
        }
        subtags += 1;
    }
    return subtags > 0;
}

fn is_keyboard_entry(entry: &str) -> bool {
    if let Some((locale, layout)) = entry.split_once(':') {
        if layout.contains(':') {
            return false;
        }
        return !locale.is_empty()
            && !layout.is_empty()
            && locale.len() >= 2
            && layout.len() >= 2
            && locale.chars().all(|ch| ch.is_ascii_hexdigit())
            && layout.chars().all(|ch| ch.is_ascii_hexdigit());
    }
    return is_locale_tag(entry);
}

pub fn resolve_locale_value(value: &str) -> Result<(String, Option<&'static LocaleChoice>), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(String::from("The locale/region can't be empty."));
    }
    if let Some(entry) = find_locale_by_name(trimmed) {
        return Ok((entry.tag.to_owned(), Some(entry)));
    }
    if let Some(entry) = find_locale_by_tag(trimmed) {
        return Ok((entry.tag.to_owned(), Some(entry)));
    }
    if !is_locale_tag(trimmed) {
        return Err(format!(
            "Unknown locale/region '{trimmed}'. Use a Windows language/region name such as English (United States) or a tag such as en-US."
        ));
    }
    return Ok((trimmed.to_owned(), None));
}

pub fn input_locale(language_id: u16, keyboard_id: u32) -> String {
    return format!("{language_id:04X}:{keyboard_id:08X}");
}

pub fn resolve_keyboard_value(
    locale: Option<&LocaleChoice>,
    locale_specified: bool,
    keyboard: &str,
) -> Result<String, String> {
    let trimmed = keyboard.trim();
    if trimmed.is_empty() {
        return Err(String::from("The keyboard layout can't be empty."));
    }
    let mut entries: Vec<String> = Vec::new();
    for part in trimmed.split(';') {
        let part = part.trim();
        if part.is_empty() {
            return Err(String::from("The keyboard layout list contains an empty entry."));
        }
        if let Some(choice) = find_keyboard_by_name(part) {
            if locale_specified && locale.is_none() {
                return Err(format!(
                    "Can't pair keyboard layout '{}' with an unknown locale/region. Choose a listed locale/region or an input locale such as 0409:00000409.",
                    choice.name
                ));
            }
            let language_id = locale
                .map(|entry| entry.language_id)
                .unwrap_or(choice.default_language_id());
            entries.push(input_locale(language_id, choice.id));
            continue;
        }
        if is_keyboard_entry(part) {
            entries.push(part.to_owned());
            continue;
        }
        return Err(format!(
            "Unknown keyboard layout '{part}'. Use a Windows keyboard layout name such as US or an input locale such as 0409:00000409."
        ));
    }
    return Ok(entries.join(";"));
}

pub fn resolve_pair(
    locale: Option<&str>,
    keyboard: Option<&str>,
) -> Result<(Option<String>, Option<String>), String> {
    let resolved_locale = match locale {
        Some(value) => {
            let (tag, entry) = resolve_locale_value(value)?;
            Some((tag, entry))
        }
        None => None,
    };
    let locale_specified = resolved_locale.is_some();
    let locale_entry = resolved_locale.as_ref().and_then(|(_, entry)| *entry);
    let locale_tag = resolved_locale.map(|(tag, _)| tag);
    let keyboard_value = match keyboard {
        Some(value) => Some(resolve_keyboard_value(
            locale_entry,
            locale_specified,
            value,
        )?),
        None => None,
    };
    return Ok((locale_tag, keyboard_value));
}

pub fn plan_ids(
    locale: Option<&LocaleChoice>,
    keyboards: &[KeyboardChoice],
) -> (Option<String>, Option<String>) {
    let locale_tag = locale.map(|entry| entry.tag.to_owned());
    let keyboard_value = if keyboards.is_empty() {
        None
    } else {
        let entries: Vec<String> = keyboards
            .iter()
            .map(|entry| {
                let language_id = locale
                    .map(|value| value.language_id)
                    .unwrap_or(entry.default_language_id());
                return input_locale(language_id, entry.id);
            })
            .collect();
        Some(entries.join(";"))
    };
    return (locale_tag, keyboard_value);
}

pub fn locale_display_name(value: &str) -> Option<String> {
    if let Some(entry) = find_locale_by_name(value).or_else(|| find_locale_by_tag(value)) {
        return Some(entry.name.to_owned());
    }
    return None;
}

pub fn keyboard_display_name(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(entry) = find_keyboard_by_name(trimmed) {
        return Some(entry.name.to_owned());
    }
    let mut names: Vec<String> = Vec::new();
    for part in trimmed.split(';') {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        if let Some(entry) = find_keyboard_by_name(part) {
            names.push(entry.name.to_owned());
            continue;
        }
        if let Some((_, layout)) = part.split_once(':') {
            if layout.contains(':') {
                return None;
            }
            let Ok(id) = u32::from_str_radix(layout, 16) else {
                return None;
            };
            let Some(entry) = find_keyboard_by_id(id) else {
                return None;
            };
            names.push(entry.name.to_owned());
            continue;
        }
        if let Some(locale) = find_locale_by_tag(part) {
            let Some(id) = locale.default_keyboard else {
                return None;
            };
            let Some(entry) = find_keyboard_by_id(id) else {
                return None;
            };
            names.push(entry.name.to_owned());
            continue;
        }
        return None;
    }
    if names.is_empty() {
        return None;
    }
    return Some(names.join(";"));
}

fn score_name(name: &str, needle: &str) -> Option<u8> {
    let lowered = name.to_lowercase();
    if lowered == needle {
        return Some(0);
    }
    if lowered.starts_with(needle) {
        return Some(1);
    }
    if lowered
        .split(|ch: char| !ch.is_alphanumeric())
        .any(|word| !word.is_empty() && word.starts_with(needle))
    {
        return Some(2);
    }
    if lowered.contains(needle) {
        return Some(3);
    }
    return None;
}

fn filter<T: Named>(table: &[T], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return (0..table.len()).collect();
    }
    let mut hits: Vec<(u8, usize)> = Vec::new();
    for (index, entry) in table.iter().enumerate() {
        if let Some(score) = score_name(entry.name(), &needle) {
            hits.push((score, index));
        }
    }
    hits.sort_by_key(|(score, _)| *score);
    return hits.into_iter().map(|(_, index)| index).collect();
}

pub fn filter_locales(query: &str) -> Vec<usize> {
    return filter(LOCALES, query);
}

pub fn filter_keyboards(query: &str) -> Vec<usize> {
    return filter(KEYBOARDS, query);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_and_unique() {
        assert!(LOCALES.len() >= 80);
        assert!(KEYBOARDS.len() >= 200);
        for pair in LOCALES.windows(2) {
            assert!(
                pair[0].name.to_lowercase() <= pair[1].name.to_lowercase(),
                "{} > {}",
                pair[0].name,
                pair[1].name
            );
        }
        for pair in KEYBOARDS.windows(2) {
            assert!(
                pair[0].name.to_lowercase() <= pair[1].name.to_lowercase(),
                "{} > {}",
                pair[0].name,
                pair[1].name
            );
        }
        for (index, entry) in LOCALES.iter().enumerate() {
            assert!(
                !LOCALES[..index]
                    .iter()
                    .any(|other| other.tag.eq_ignore_ascii_case(entry.tag)),
                "duplicate tag {}",
                entry.tag
            );
            assert!(
                !LOCALES[..index]
                    .iter()
                    .any(|other| other.name.to_lowercase() == entry.name.to_lowercase()),
                "duplicate locale name {}",
                entry.name
            );
        }
        for (index, entry) in KEYBOARDS.iter().enumerate() {
            assert!(
                !KEYBOARDS[..index].iter().any(|other| other.id == entry.id),
                "duplicate keyboard id {:08X}",
                entry.id
            );
            assert!(
                !KEYBOARDS[..index]
                    .iter()
                    .any(|other| other.name.to_lowercase() == entry.name.to_lowercase()),
                "duplicate keyboard name {}",
                entry.name
            );
        }
        for locale in LOCALES {
            if let Some(id) = locale.default_keyboard {
                assert!(
                    find_keyboard_by_id(id).is_some(),
                    "missing default keyboard for {}",
                    locale.tag
                );
            }
        }
        return;
    }

    #[test]
    fn known_locales_and_keyboards_map_to_microsoft_ids() {
        let us = find_locale_by_name("English (United States)").expect("en-US");
        assert_eq!(us.tag, "en-US");
        assert_eq!(us.language_id, 0x0409);
        assert_eq!(us.default_keyboard, Some(0x00000409));
        let german = find_locale_by_name("German (Germany)").expect("de-DE");
        assert_eq!(german.tag, "de-DE");
        assert_eq!(german.language_id, 0x0407);
        assert_eq!(german.default_keyboard, Some(0x00000407));
        let canadian = find_locale_by_name("French (Canada)").expect("fr-CA");
        assert_eq!(canadian.tag, "fr-CA");
        assert_eq!(canadian.language_id, 0x0C0C);
        assert_eq!(canadian.default_keyboard, Some(0x00001009));
        let japanese = find_locale_by_name("Japanese (Japan)").expect("ja-JP");
        assert_eq!(japanese.tag, "ja-JP");
        assert_eq!(japanese.default_keyboard, None);
        assert_eq!(find_locale_by_tag("en-us").unwrap().tag, "en-US");
        assert_eq!(find_keyboard_by_name("US").unwrap().id, 0x00000409);
        assert_eq!(
            find_keyboard_by_name("United States-Dvorak").unwrap().id,
            0x00010409
        );
        assert_eq!(find_keyboard_by_name("German").unwrap().id, 0x00000407);
        assert_eq!(
            find_keyboard_by_name("United Kingdom").unwrap().id,
            0x00000809
        );
        assert!(find_keyboard_by_name("US").unwrap().default_language_id() == 0x0409);
        return;
    }

    #[test]
    fn resolve_pair_accepts_names_and_legacy_ids() {
        assert_eq!(
            resolve_pair(Some("English (United States)"), Some("US")).unwrap(),
            (Some(String::from("en-US")), Some(String::from("0409:00000409")))
        );
        assert_eq!(
            resolve_pair(Some("German (Germany)"), Some("US")).unwrap(),
            (Some(String::from("de-DE")), Some(String::from("0407:00000409")))
        );
        assert_eq!(
            resolve_pair(Some("english (united states)"), Some("united states-dvorak"))
                .unwrap(),
            (
                Some(String::from("en-US")),
                Some(String::from("0409:00010409"))
            )
        );
        assert_eq!(
            resolve_pair(Some("en-US"), Some("0409:00000409")).unwrap(),
            (Some(String::from("en-US")), Some(String::from("0409:00000409")))
        );
        assert_eq!(
            resolve_pair(None, Some("US")).unwrap(),
            (None, Some(String::from("0409:00000409")))
        );
        assert_eq!(
            resolve_pair(None, Some("Canadian French")).unwrap(),
            (None, Some(String::from("0C0C:00001009")))
        );
        assert_eq!(
            resolve_pair(Some("zh-Hans-CN"), Some("0409:00000409")).unwrap(),
            (
                Some(String::from("zh-Hans-CN")),
                Some(String::from("0409:00000409"))
            )
        );
        assert!(resolve_pair(Some("zh-Hans-CN"), Some("US")).is_err());
        assert!(resolve_pair(Some("en US"), None).is_err());
        assert!(resolve_pair(Some(""), None).is_err());
        assert!(resolve_pair(None, Some("")).is_err());
        assert!(resolve_pair(None, Some("not a keyboard")).is_err());
        assert_eq!(
            resolve_pair(None, Some("0409:00000409;0407:00000407")).unwrap(),
            (
                None,
                Some(String::from("0409:00000409;0407:00000407"))
            )
        );
        assert_eq!(
            resolve_pair(Some("de-DE"), Some("German;US")).unwrap(),
            (
                Some(String::from("de-DE")),
                Some(String::from("0407:00000407;0407:00000409"))
            )
        );
        return;
    }

    #[test]
    fn plan_ids_pairs_locale_language_with_keyboard_layout() {
        let us = find_locale_by_name("English (United States)").unwrap();
        let german = find_locale_by_name("German (Germany)").unwrap();
        let us_keyboard = *find_keyboard_by_name("US").unwrap();
        let german_keyboard = *find_keyboard_by_name("German").unwrap();
        assert_eq!(
            plan_ids(Some(us), &[us_keyboard]),
            (
                Some(String::from("en-US")),
                Some(String::from("0409:00000409"))
            )
        );
        assert_eq!(
            plan_ids(Some(german), &[us_keyboard]),
            (
                Some(String::from("de-DE")),
                Some(String::from("0407:00000409"))
            )
        );
        assert_eq!(
            plan_ids(Some(german), &[german_keyboard]),
            (
                Some(String::from("de-DE")),
                Some(String::from("0407:00000407"))
            )
        );
        assert_eq!(
            plan_ids(Some(german), &[us_keyboard, german_keyboard]),
            (
                Some(String::from("de-DE")),
                Some(String::from("0407:00000409;0407:00000407"))
            )
        );
        assert_eq!(
            plan_ids(None, &[us_keyboard, german_keyboard]),
            (
                None,
                Some(String::from("0409:00000409;0407:00000407"))
            )
        );
        assert_eq!(plan_ids(Some(us), &[]), (Some(String::from("en-US")), None));
        assert_eq!(
            plan_ids(None, &[us_keyboard]),
            (None, Some(String::from("0409:00000409")))
        );
        return;
    }

    #[test]
    fn display_names_convert_ids_to_human_names() {
        assert_eq!(
            locale_display_name("en-US").as_deref(),
            Some("English (United States)")
        );
        assert_eq!(
            locale_display_name("English (United States)").as_deref(),
            Some("English (United States)")
        );
        assert_eq!(locale_display_name("not-a-locale-name!").as_deref(), None);
        assert_eq!(keyboard_display_name("0409:00000409").as_deref(), Some("US"));
        assert_eq!(
            keyboard_display_name("0409:00010409").as_deref(),
            Some("United States-Dvorak")
        );
        assert_eq!(keyboard_display_name("US").as_deref(), Some("US"));
        assert_eq!(keyboard_display_name("en-US").as_deref(), Some("US"));
        assert_eq!(
            keyboard_display_name("0409:00000409;0407:00000407").as_deref(),
            Some("US;German")
        );
        assert_eq!(keyboard_display_name("0409:0000FFFF").as_deref(), None);
        assert_eq!(keyboard_display_name("0409:{GUID}").as_deref(), None);
        return;
    }

    #[test]
    fn search_ranks_prefix_and_word_matches_first() {
        let all = filter_locales("");
        assert_eq!(all.len(), LOCALES.len());
        let german = filter_locales("german");
        assert_eq!(LOCALES[german[0]].name, "German (Germany)");
        assert!(filter_locales("en-us").is_empty());
        let us = filter_keyboards("us");
        assert_eq!(KEYBOARDS[us[0]].name, "US");
        assert!(KEYBOARDS[us[1]].name.starts_with("US "));
        let dvorak = filter_keyboards("dvorak");
        assert_eq!(KEYBOARDS[dvorak[0]].name, "United States-Dvorak");
        assert!(filter_keyboards("zzzz").is_empty());
        let turkish = filter_locales("türkiye");
        assert_eq!(LOCALES[turkish[0]].tag, "tr-TR");
        return;
    }
}
