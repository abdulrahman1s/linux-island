# الأمر linux-island. أسماء الأوامر والخيارات لا تُترجم.

cli-help =
    linux-island [OPTIONS]        عرض الجزيرة
    linux-island msg COMMAND      إرسال أمر إلى الجزيرة العاملة
    linux-island lock             قفل الشاشة. ينتهي الأمر حين تُقفل
    linux-island render FOLDER    رسم واجهاتها وحركاتها في صور

    الخيارات:
      --demo           تشغيل أغانٍ غير موجودة
      --notch WxH      حجم النتوء بالبكسل المنطقي (الافتراضي 165x33)
      --font NAME      الافتراضي: Inter
      --language CODE  إحدى en و ar. الافتراضي: لغة النظام
      --hover          الفتح عند مرور المؤشر
      --simulated      الشاشة ليس فيها نتوء حقيقي
      --reverse        عكس اتجاهات السحب
      --version
lock-help =
    linux-island lock [OPTIONS]   قفل الشاشة. ينتهي الأمر حين تُقفل

      --foreground        البقاء حتى فتح القفل، لخدمة systemd
      --style NAME        شكل المشغّل: glass أو clear أو frosted
      --wallpaper PATH    الافتراضي: خلفية noctalia
      --notch WxH         كما في الجزيرة
      --font NAME
      --language CODE
      --safe              الرسم دون معالج الرسوميات
cli-commands =
    الأوامر:
      open | close | toggle                  الواجهة الموسّعة
      peek                                   عنوان المقطع للحظات
      hud KIND PERCENT [off]                 volume, brightness, keyboard, charging,
                                             unplugged, low-battery, low-power,
                                             headphones, low-headphones, focus,
                                             copied, screenshot
      volume up|down [PERCENT] [MOST]        تغيير بمقدار PERCENT (الافتراضي 6.25) كما تفعل المفاتيح
      volume mute
      focus                                  تغيّر وضع عدم الإزعاج: افحصه واعرضه
      brightness|keyboard up|down [PERCENT]
      play-pause | next | previous
      airdrop                                الاستقبال عبر AirDrop لعشر دقائق، أو إيقافه
      azan [fajr|stop]                       الأذان كما عند دخول وقته، أو إيقافه
cli-needs-value = يحتاج { $option } إلى قيمة
cli-no-size = «{ $value }» ليس حجمًا مثل 165x33
cli-no-language = لا توجد ترجمة للغة «{ $value }» بعد. المتاح: { $languages }
cli-no-hud = لا يوجد مؤشر باسم «{ $kind }»
cli-no-percentage = «{ $value }» ليست نسبة مئوية
cli-unknown = غير معروف: { $word }
cli-not-running = الأمر linux-island لا يعمل الآن
cli-running = الأمر linux-island يعمل بالفعل
lock-denied = برنامج آخر أقفل الشاشة
lock-no-wayland = يحتاج هذا الأمر إلى مدير نوافذ Wayland

obs-server-off = OBS: شغّل خادم WebSocket فيه (الأدوات، إعدادات خادم WebSocket) لتعرض الجزيرة ما يسجله
obs-no-connection = OBS: تعذر الاتصال بخادم WebSocket ({ $problem })
qbittorrent-needs-key = qBittorrent: واجهة الويب تطلب كلمة مرور، لذا يُحسب التقدم من القرص. اسمح لهذا الحاسوب بالدخول دونها، أو اضبط qbittorrent_key_file
airdrop-not-installed = يحتاج AirDrop إلى Omdrop، وأن يكون مفعّلًا في الإعدادات
