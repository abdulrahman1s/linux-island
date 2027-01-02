# تطبيق الإعدادات، وما هو خطأ في config.toml.

settings-title = إعدادات لينكس آيلاند

# config.toml
config-no-home = مجلد الإعدادات غير معروف: لا XDG_CONFIG_HOME ولا HOME محدد
config-unreadable = تعذّرت قراءة config.toml: { $error }
config-broken = في config.toml خطأ: { $error }
config-wrong-value = لا يمكن أن تكون قيمة { $name } هي { $value }. استُخدمت القيمة الافتراضية.
config-wrong-choice = لا يمكن أن تكون قيمة { $name } هي { $value }، بل إحدى هذه: { $choices }. استُخدمت القيمة الافتراضية.
config-out-of-range = القيمة { $name } = { $value } ليست بين { $min } و{ $max }. استُخدمت القيمة الافتراضية.
config-locked-nix = هذه الإعدادات مصدرها إعداد NixOS لديك. غيّرها من هناك.
config-locked-permission = لا يمكن تغيير { $path }: لا توجد صلاحية
config-not-saved = تعذّر حفظ { $path }

# سطر الأوامر
settings-help =
    إعدادات linux-island.

    الاستخدام: linux-island-settings [OPTIONS]

      --page NAME          افتح هذه الصفحة: { $pages }
      --place prayer|weather  افتح الخريطة لهذا المكان
      --introduction       اعرض المقدمة
      --language CODE      استخدم هذه اللغة
      --theme light|dark   لا تتبع مظهر النظام
      --screenshot FILE    احفظ صورة للصفحة بصيغة PNG ثم أغلق
      --size WIDTHxHEIGHT  مقاس النافذة
      --version
settings-bad-option = { $word } ليس خيارًا، أو أن قيمته ناقصة أو خاطئة

# مجموعات الصفحات
group-notifications = الإشعارات
group-activities = الأنشطة المباشرة
group-app = لينكس آيلاند
group-apps = التطبيقات

page-general = عام
page-battery = البطارية
page-connectivity = الاتصال
page-focus = التركيز
page-display = الشاشة
page-sound = الصوت
page-now-playing = قيد التشغيل
page-calendar = التقويم
page-lock-screen = شاشة القفل
page-about = حول
page-apps = إشعارات التطبيقات
page-compositor = مدير النوافذ
page-copies = النسخ
page-airdrop = AirDrop
page-privacy = الخصوصية
page-prayer = مواقيت الصلاة
page-third-party = تطبيقات خارجية

# عناوين البطاقات
section-idle-activity = حين لا يحدث شيء
section-behaviour = السلوك
section-gestures = الإيماءات
section-tuning = مقاس النتوء
section-allowed-notifications = الإشعارات المسموح بها
section-source = المصدر
section-quick-peek = لمحة سريعة
section-time-to-leave = وقت المغادرة
section-weather = الطقس
section-widgets = الأدوات
section-screenshots = لقطات الشاشة
section-prayer-times = المواقيت
section-azan = الأذان
section-airdrop-needs = على هذا الحاسوب
section-airdrop-setup = ما تحتاج إليه

# لكل إعداد نص، باسمه في config.toml
set-launch-at-login = التشغيل عند تسجيل الدخول
set-hide-while-in-fullscreen = إخفاء في وضع ملء الشاشة
set-hide-while-in-mission-control = إخفاء في النظرة العامة
set-hide-while-gaming = إخفاء أثناء اللعب
set-force-simulated-notch = رسم النتوء دائمًا
set-show-on-display = العرض على
set-most-recent-activity = أحدث نشاط
set-idle-activity = نشاط الخمول
set-force-enable-activity = إبقاؤه ظاهرًا
set-translucent-settings-window = نافذة إعدادات شفافة
set-expand-notch-on-hover = التوسّع عند مرور المؤشر
set-hover-duration = مدة المرور
set-natural-movement = حركة طبيعية
set-swipe-to-toggle = السحب للفتح والإغلاق
set-swipe-to-cycle-activity = السحب لتغيير النشاط
set-swipe-to-dismiss = السحب للإبعاد
set-swipe-to-skip = السحب لتخطي المقاطع
set-notch-adjusted-width = العرض
set-notch-adjusted-height = الارتفاع
set-enable-battery = البطارية
set-battery-duration = المدة
set-notify-on-low-power-mode = إشعار عند توفير الطاقة
set-save-in-low-power-mode = استهلاك أقل أثناء توفير الطاقة
set-warn-on-low-battery = تحذير عند انخفاض البطارية
set-low-battery-threshold = التحذير تحت
set-play-sound-on-low-battery = تشغيل صوت عند انخفاضها
set-hide-battery-label = إخفاء التسمية
set-hide-battery-percentage = إخفاء النسبة
set-enable-connectivity = الاتصال
set-connectivity-duration = المدة
set-warn-on-low-connect-battery = تحذير عند انخفاض بطارية جهاز
set-low-connect-battery-threshold = التحذير تحت
set-play-sound-on-low-connect-battery = تشغيل صوت عند انخفاضها
set-enable-focus = التركيز
set-focus-duration = المدة
set-replace-waveform-during-focus = إظهار قمر بدل الموجة
set-hide-label = إخفاء التسمية
set-allow-battery-when-focused = البطارية
set-allow-connectivity-when-focused = الاتصال
set-allow-brightness-when-focused = الشاشة
set-allow-volume-when-focused = الصوت
set-enable-brightness = الشاشة
set-brightness-duration = المدة
set-show-brightness-percentage = إظهار النسبة
set-hide-brightness-label = إخفاء التسمية
set-enable-volume = الصوت
set-volume-duration = المدة
set-show-volume-percentage = إظهار النسبة
set-hide-volume-label = إخفاء التسمية
set-enable-now-playing = قيد التشغيل
set-idle-duration = البقاء بعد الإيقاف المؤقت
set-use-live-waveform = موجة حية
set-disable-waveform = بلا موجة بجانب النتوء
set-disable-album-art-flip = عدم قلب الغلاف
set-hide-while-source-is-active = إخفاء حين يكون تطبيقه في المقدمة
set-hide-song-title-extras = اختصار العناوين الطويلة
set-automatic-music-app = تلقائي
set-music-app = المشغّل
set-enable-quick-peek = لمحة سريعة
set-when-song-changes = عند تغيّر المقطع
set-peek-duration = مدة اللمحة
set-enable-calendar = التقويم
set-time-before-event = الوقت قبل الحدث
set-play-sound-on-calendar-event = تشغيل صوت عند بدء حدث
set-play-hourly-chime = رنين كل ساعة
set-use-calendar-color = استخدام لون التقويم
set-disable-activity-during-events = إخفاء بعد بدء الحدث
set-show-weather-on-empty-day = الطقس في يوم بلا أحداث
set-weather-place = المكان
set-weather-provider = مصدر الطقس
set-google-weather-key-file = ملف مفتاح Google
set-bar-height = ارتفاع شريطك
set-use-event-indicators = نقاط على أيام الأحداث
set-always-show-month-view = إظهار الشهر دائمًا
set-notify-when-time-to-leave = تذكيري بالمغادرة
set-time-to-leave-buffer = قبل الحدث
set-time-to-leave-duration = المدة
set-play-sound-on-time-to-leave = تشغيل صوت
set-enable-calendar-quick-peek = لمحة سريعة
set-before-event-starts = قبل بدء الحدث
set-when-event-is-starting = عند بدء الحدث
set-calendar-peek-duration = مدة اللمحة
set-use-colored-calendar-indicator = علامة ملوّنة للتقويم
set-enable-lock-screen = شاشة القفل
set-keep-awake = إبقاء الشاشة مضاءة
set-play-sound-on-lock = تشغيل صوت عند القفل
set-play-sound-on-unlock = تشغيل صوت عند فتح القفل
set-allow-battery-widget-when-locked = البطارية
set-allow-connectivity-widget-when-locked = الاتصال
set-allow-focus-widget-when-locked = التركيز
set-allow-calendar-widget-when-locked = التقويم
set-allow-weather-widget-when-locked = الطقس
set-allow-now-playing-widget-when-locked = قيد التشغيل
set-hide-idle-duration = إخفاء بعد الإيقاف المؤقت
set-show-volume-control = شريط مستوى الصوت
set-now-playing-widget-offset = الموضع
set-allow-battery-when-locked = البطارية
set-allow-connectivity-when-locked = الاتصال
set-allow-focus-when-locked = التركيز
set-allow-brightness-when-locked = الشاشة
set-allow-volume-when-locked = الصوت
set-notify-on-unplug = عند فصل الشاحن
set-notifications = إشعارات التطبيقات
set-notification-duration = المدة
set-allow-notifications-when-focused = حتى مع تفعيل التركيز
set-allow-notifications-when-gaming = حتى أثناء اللعب
set-enable-workspace = تغيير مساحة العمل
set-enable-keyboard-layout = تغيير لغة لوحة المفاتيح
set-compositor-duration = المدة
set-enable-screenshot = لقطات الشاشة
set-screenshot-duration = المدة
set-screenshot-editor = التحرير باستخدام
set-enable-copy = النصوص والملفات المنسوخة
set-copy-duration = المدة
set-enable-airdrop = AirDrop
set-airdrop-hint = تلميح أولًا ثم الفتح
set-airdrop-nearby = ملاحظة الملفات القريبة
set-airdrop-always = جاهز للاستلام دائمًا
set-copy-airdrop = نسخ الملفات المستلمة
set-show-microphone-use = استخدام الميكروفون
set-show-camera-use = استخدام الكاميرا
set-show-screen-recording = تسجيل الشاشة أو مشاركتها
set-enable-prayer-times = مواقيت الصلاة
set-time-before-prayer = العد التنازلي قبل الصلاة
set-play-sound-on-prayer = تشغيل صوت
set-enable-azan = الأذان
set-azan-voice = أذان الصلوات
set-azan-file = الملف
set-fajr-azan-voice = أذان الفجر
set-fajr-azan-file = ملف الفجر
set-azan-volume = مستوى الصوت
set-pause-media-on-azan = إيقاف ما يُشغَّل مؤقتًا
set-resume-media-after-azan = المتابعة بعد الأذان
set-allow-azan-when-focused = حتى عند تفعيل عدم الإزعاج
set-azan-at-fajr = التشغيل عند الفجر
set-azan-at-dhuhr = التشغيل عند الظهر
set-azan-at-asr = التشغيل عند العصر
set-azan-at-maghrib = التشغيل عند المغرب
set-azan-at-isha = التشغيل عند العشاء
set-prayer-place = المكان
set-prayer-method = طريقة الحساب
set-prayer-asr = العصر

# ما يقوله زر المعلومات
info-launch-at-login = تشغّل إحدى خدمات نظامك الجزيرة بالفعل.
info-hide-while-in-mission-control = لمديري النوافذ ذوي النظرة العامة، مثل niri.
info-hide-while-gaming = عندما تكون نافذة لعبة في المقدمة. حول النتوء الحقيقي يستمر ظهور مستوى الصوت والسطوع والتحذيرات.
info-show-on-display = الرئيسية هي الشاشة التي عليها التركيز.
info-translucent-settings-window = يظهر ما خلف هذه النافذة من خلالها، مع ضبابية إن كان مدير النوافذ يدعمها.
info-expand-notch-on-hover = تُفتح الجزيرة بلا نقر، فلا يفعل النقر عليها وهي صغيرة شيئًا.
info-natural-movement = تتبع الجزيرة أصابعك، كما تفعل الصفحة عند التمرير.
info-swipe-to-cycle-activity = اسحب إلى الأسفل على الجزيرة المفتوحة للنشاط التالي.
info-swipe-to-dismiss = اسحب إلى الجانب لإبعاد نشاط، وبالعكس لإعادته.
info-save-in-low-power-mode = تتحرك الموجة والتقدّم والعناوين الطويلة بسلاسة أقل، ولا تستمع الموجة الحية. لا يتأخر أي شيء.
info-use-live-waveform = يستمع إلى ما يشغّله الحاسوب. لا يُسجَّل شيء.
info-time-to-leave = الطريق غير معروف، لذلك يُستخدم الوقت نفسه لكل حدث له مكان.
info-weather = خط العرض وخط الطول. يُرسلان إلى الخدمة التي تختارها، ولا طقس بدونهما.
info-weather-provider = Weather data by Open-Meteo.com (CC BY 4.0). Google Maps: Includes weather data from Google.
info-google-weather-key-file = ملف فيه مفتاح Weather API من Google Maps Platform ولا شيء غيره. ينبغي ألا يقرأه سواك.
info-bar-height = حيث لا نتوء، يكون ارتفاع الجزيرة كارتفاع الشريط أعلى الشاشة.
info-widgets = تظهر على شاشة القفل طوال الوقت.
info-notifications = «بجانب برنامج آخر» يُبقي برنامج الإشعارات كما هو مع سجلّه. أوقف نوافذه المنبثقة وإلا رأيت كل رسالة مرتين.
info-allow-notifications-when-gaming = عندما تكون نافذة لعبة في المقدمة. يشمل ذلك التنزيلات المكتملة. الإشعارات العاجلة تظهر ما لم تكن الجزيرة مخفية.
info-screenshots = مرّر المؤشر فوق الجزيرة بعد التقاط الشاشة لتحرير اللقطة أو نسخها أو حذفها.
info-screenshot-editor = برنامج يستقبل الصورة. إن تُرك فارغًا يُستخدم محرّر الجزيرة، أو أول برنامج مثبّت من satty وswappy وغيرهما إن لم يكن موجودًا.
info-airdrop = اسحب الملفات أو الصور أو الروابط أو النصوص إلى الجزيرة لإرسالها. يحتاج إلى Omdrop وبطاقة Wi-Fi يدعمها.
info-airdrop-hint = عند سحب شيء إلى الجزيرة تكبر قليلًا أولًا وتعرض رمز AirDrop، ثم تفتح إذا بقيت فوقها لحظة.
info-airdrop-nearby = تعرض الجزيرة رمز AirDrop أيضًا عند سحب شيء بالقرب منها. عندها لا يمكن إفلات شيء على ما بجوارها أو تحتها مباشرة، أما النقرات فتصل إليه.
info-airdrop-always = يمكن لكل قريب أن يرسل إليك ملفات في أي وقت، دون أن تُسأل. بعد السكون قد تمر دقيقتان حتى يظهر لهم هذا الحاسوب من جديد. ويستهلك طاقة أكثر قليلًا.
info-copy-airdrop = ما تستلمه يُنسخ أيضًا إلى الحافظة لتلصقه حيث تريد.
info-prayer-place = خط العرض وخط الطول. يبقيان على هذا الحاسوب. بدونهما يُستخدم موقع noctalia أو موقع الطقس.
info-prayer-method = «تلقائي» هي طريقة إضافة مواقيت الصلاة في noctalia، أو رابطة العالم الإسلامي.
info-prayer-asr = القياسي هو مذهب الشافعية والمالكية والحنابلة.
info-azan = يُرفع الأذان عند دخول وقت الصلاة. لإيقافه مرّر الصلاة جانبًا أو اضغط زر التشغيل.
info-fajr-azan-voice = في أذان الفجر عبارة «الصلاة خير من النوم»، وليست في التسجيلات المرفقة. أما التكبير فهو نفسه في كل أذان. لأذان فجر كامل اختر ملفًا من عندك.
info-azan-volume = نسبة من مستوى صوت الحاسوب. يمكن تغييره أثناء الأذان.
info-pause-media-on-azan = الموسيقى والمقاطع في كل المشغلات والمتصفحات. مع «صامت» تتوقف ثلاث دقائق.

# خيارات مع صورة
choice-none = بلا
choice-now-playing = التشغيل
choice-calendar = التقويم
choice-duo = كلاهما
choice-white = أبيض
choice-accent = ملوّن
choice-glow = متوهّج
choice-level = حسب المستوى
choice-smooth = سلس
choice-fast = سريع
choice-instant = فوري
choice-symbol = رمز
choice-device = الجهاز
choice-mono = بسيط
choice-color = ملوّن
choice-gradient = متدرج
choice-open-meteo = Open-Meteo
choice-google = Google
choice-like = إعجاب
choice-shuffle = عشوائي
choice-repeat = تكرار
choice-copy-link = نسخ الرابط
choice-conditions = الأحوال
choice-sun = الشمس
choice-precipitation = المطر
choice-glass = زجاجي
choice-clear = شفاف
choice-frosted = مصنفر
choice-notifications-off = متوقف
choice-notifications-mirror = بجانب برنامج آخر
choice-notifications-server = الجزيرة فقط
choice-asr-standard = القياسي
choice-asr-hanafi = الحنفي

# الخريطة لاختيار مكان
place-open = الاختيار من الخريطة
place-title = اختيار مكان
place-search = ابحث عن مدينة
place-results = المدن المطابقة
place-not-found = لا توجد مدينة بهذا الاسم. انقر على الخريطة بدلًا من ذلك.
place-map = خريطة. تحركها مفاتيح الأسهم، ويغيّر زائد وناقص حجمها، وتختار المسافة ما في وسطها.
place-none = لم يُحدد مكان بعد
place-hint = انقر على الخريطة أو ابحث عن مدينة
place-nowhere = بعيد عن أي مدينة
place-nearer = تقريب
place-further = إبعاد
place-of-weather = مثل مكان الطقس
place-of-prayer = مثل مواقيت الصلاة
place-cancel = إلغاء
place-choose = اختيار

# تسجيلات الأذان
azan-medina = المدينة المنورة
azan-azeez = عاقب عزيز
azan-andrewler = مع دعاء الأذان
azan-takbir = التكبير فقط
azan-none = صامت
azan-file = ملف من عندك

# طرق حساب مواقيت الصلاة
method-auto = تلقائي
method-muslim-world-league = رابطة العالم الإسلامي
method-north-america = أمريكا الشمالية
method-egypt = الهيئة المصرية للمساحة
method-umm-al-qura = أم القرى
method-karachi = كراتشي
method-tehran = طهران
method-jafari = الجعفري
method-gulf = الخليج
method-kuwait = الكويت
method-qatar = قطر
method-singapore = سنغافورة
method-france = فرنسا
method-turkey = تركيا
method-russia = روسيا
method-moonsighting = لجنة رؤية الهلال
method-dubai = دبي
method-malaysia = ماليزيا
method-tunisia = تونس
method-algeria = الجزائر
method-indonesia = إندونيسيا
method-morocco = المغرب
method-portugal = البرتغال
method-jordan = الأردن

display-main = الشاشة الرئيسية
display-built-in = الشاشة المدمجة
display-all = كل الشاشات
player-system = ما يُشغَّل الآن

unit-seconds = ث
unit-minutes = د
unit-percent = ٪
unit-pixels = بكسل

play-sound = استماع
stop-sound = إيقاف
choose-file = اختيار…
sound-files = ملفات صوتية
more-information = مزيد من المعلومات

about-version = الإصدار { $version }
about-text = جزيرة صغيرة أعلى شاشتك للموسيقى والأحداث ورسائل النظام.
about-website = الشيفرة المصدرية
about-issue = الإبلاغ عن مشكلة
about-introduction = عرض المقدمة
about-file = ملف الإعدادات

# المقدمة
intro-text = جزيرة صغيرة أعلى شاشتك. تكبر حين يوجد ما يستحق الرؤية، وتبتعد عن طريقك حين لا يوجد.
intro-skip = اسحب جانبًا لتخطي مقطع
intro-open = اسحب إلى الأسفل لفتحها
intro-click = انقر للعرض الكامل
intro-start = لنبدأ

# التطبيقات الخارجية
app-browsers = المتصفحات
app-event-download-progress = تقدم التنزيل
app-event-download-done = اكتمال التنزيل
app-only-in-front = فقط عندما يكون في المقدمة
app-nothing = لا شيء
app-event-recording = التسجيل
app-event-streaming = البث المباشر
app-event-recording-saved = حفظ التسجيل
app-event-replay-saved = حفظ الإعادة
info-app-qbittorrent = يعمل دون أي إعداد. للحصول على أرقام دقيقة، شغّل واجهة الويب في خيارات qBittorrent واسمح بالدخول من هذا الحاسوب دون كلمة مرور. عندها يستطيع أي برنامج على هذا الحاسوب التحكم في qBittorrent.
info-app-obs = شغّل خادم WebSocket في OBS مرة واحدة: الأدوات، إعدادات خادم WebSocket. اترك كلمة المرور مفعّلة، فالجزيرة تجدها بنفسها.

# AirDrop
state-found = موجود
state-missing = غير موجود
airdrop-needs-omdrop = Omdrop
airdrop-needs-interface = واجهة الشبكة awdl0
airdrop-needs-receiver = الخدمة airdrop-receiver
airdrop-setup-card = بطاقة Wi-Fi تدعمه: بطاقات أجهزة Mac بمعالجات Apple، وبعض البطاقات الأخرى.
airdrop-setup-omdrop = برنامج Omdrop الذي ينقل الملفات. ثبّته مع خدمة المستخدم airdrop-receiver، ثم أعد تشغيل الجزيرة.
airdrop-setup-nixos = على NixOS فعّل services.linux-island.airDrop.enable. ومع Aurora Silicon يثبّت aurora.awdl.enable برنامج Omdrop، وينشئ aurora.awdl.createAtBoot الواجهة awdl0.
airdrop-setup-firewall = للاستلام افتح منفذ TCP رقم 8771 في الجدار الناري، للواجهة awdl0 فقط.
airdrop-setup-phone = للإرسال إلى iPhone اختر فيه «الجميع لمدة 10 دقائق» ضمن AirDrop.
airdrop-setup-receive = للاستلام شغّل ‪linux-island msg airdrop‬ أو خصص له مفتاحًا. يمكن لكل قريب أن يرسل إليك ملفات لمدة عشر دقائق، دون أن تُسأل. أو فعّل «جاهز للاستلام دائمًا».
airdrop-website = موقع Omdrop
