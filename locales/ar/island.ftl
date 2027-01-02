# الجزيرة نفسها. المساحة ضيقة، فلتكن النصوص قصيرة.

nothing-playing = لا شيء قيد التشغيل

# تغييرات تظهر بجانب النتوء للحظات.
sound = الصوت
display = الشاشة
keyboard = لوحة المفاتيح
charging = قيد الشحن
on-battery = على البطارية
low-battery = البطارية منخفضة
low-power = طاقة منخفضة
on = مفعّل
off = متوقف

# التقويم
no-events-today = لا أحداث اليوم
now = الآن
in-minutes = { $count ->
    [one] خلال دقيقة
    [two] خلال دقيقتين
    [few] خلال { $count } دقائق
   *[other] خلال { $count } دقيقة
}

# مواقيت الصلاة
prayer-fajr = الفجر
prayer-sunrise = الشروق
prayer-dhuhr = الظهر
prayer-jumuah = الجمعة
prayer-asr = العصر
prayer-maghrib = المغرب
prayer-isha = العشاء

# Lengths of time, as short as possible
duration-days = { $count } ي
duration-hours = { $count } س
duration-minutes = { $count } د
duration-seconds = { $count } ث
duration-hours-minutes = { $count } س { $minutes } د

# Weather
weather-sunny = مشمس
weather-mostly-sunny = مشمس غالبًا
weather-clear = صافٍ
weather-mostly-clear = صافٍ غالبًا
weather-partly-cloudy = غائم جزئيًا
weather-cloudy = غائم
weather-foggy = ضباب
weather-drizzle = رذاذ
weather-rain = مطر
weather-heavy-rain = مطر غزير
weather-sleet = مطر ثلجي
weather-snow = ثلج
weather-thunderstorms = عواصف رعدية
weather-unknown = غير معروف
weather-problem-key-file = ملف مفتاح طقس Google مفقود أو لا يحتوي على مفتاح صالح
weather-problem-key-is-open = يمكن لمستخدمين آخرين قراءة ملف مفتاح طقس Google
weather-problem-key-refused = رفضت Google مفتاح الطقس
weather-problem-not-enabled = فعّل Weather API والفوترة لمفتاح Google
weather-problem-quota = نفدت حصة طقس Google

# The lock screen
lock-date =
    { $weekday ->
        [0] الأحد
        [1] الاثنين
        [2] الثلاثاء
        [3] الأربعاء
        [4] الخميس
        [5] الجمعة
       *[6] السبت
    } { $day } { $month ->
        [0] يناير
        [1] فبراير
        [2] مارس
        [3] أبريل
        [4] مايو
        [5] يونيو
        [6] يوليو
        [7] أغسطس
        [8] سبتمبر
        [9] أكتوبر
        [10] نوفمبر
       *[11] ديسمبر
    }
lock-focus = عدم الإزعاج
lock-password = أدخل كلمة المرور
lock-finger = البصمة أو كلمة المرور
lock-wrong = كلمة المرور خاطئة
lock-wait =
    { $seconds ->
        [one] حاول مجددًا بعد ثانية
        [two] حاول مجددًا بعد ثانيتين
        [few] حاول مجددًا بعد { $seconds } ثوانٍ
       *[other] حاول مجددًا بعد { $seconds } ثانية
    }
lock-broken = تعذّر التحقق من كلمة المرور
lock-caps = مفتاح الأحرف الكبيرة مفعّل
lock-finger-wrong = لم يتم التعرف على البصمة
lock-finger-again = المس المستشعر مرة أخرى
lock-finger-needs-password = أدخل كلمة المرور لاستخدام البصمة
lock-sleep = إسبات
lock-restart = إعادة التشغيل
lock-shut-down = إيقاف التشغيل
# After the first click or key
lock-restart-again = اضغط مرة أخرى لإعادة التشغيل
lock-shut-down-again = اضغط مرة أخرى لإيقاف التشغيل
# Another program prevents it, or others are logged in
lock-power-refused = لا يمكن ذلك الآن
lock-minutes = { "\u200F" }{ $minutes } د
lock-hours = { "\u200F" }{ $hours } س
lock-hours-minutes = { "\u200F" }{ $hours } س { $minutes } د

# تنزيلات Steam
steam-preparing = جارٍ التحضير
steam-downloading = جارٍ التنزيل
steam-installing = جارٍ التثبيت
steam-verifying = جارٍ التحقق
steam-finishing = جارٍ الإنهاء
steam-speed = { $phase } · { $speed }/ث
steam-of = { $done } من { $total }
steam-seconds-left = بقي { $count } ث
steam-minutes-left = بقي { $count } د
steam-hours-left = بقي { $hours } س { $minutes } د
steam-done = جاهزة للعب
steam-play = العب

# A download of a browser or qBittorrent
download-done = اكتمل التنزيل
download-open = فتح
download-show = عرض في المجلد
download-unnamed = تنزيل جديد
# $app is a name such as Firefox.
download-count = { $app } · { $count ->
    [two] تنزيلان
    [few] { $count } تنزيلات
   *[other] { $count } تنزيلًا
}
# Nobody sends anything right now.
torrent-stalled = في انتظار الآخرين

obs-recording = جارٍ التسجيل
obs-paused = التسجيل متوقف مؤقتًا
# A stream, which others see now.
obs-live = بث مباشر
obs-also-recording = مع التسجيل
obs-reconnecting = جارٍ إعادة الاتصال…
# Of the last frames, because the network is too slow.
obs-dropped = فُقد { $part }٪ من الإطارات
obs-pause = إيقاف مؤقت
obs-resume = استئناف
obs-stop = إيقاف
obs-save-replay = حفظ الإعادة
obs-recorded = حُفظ التسجيل
obs-replay-saved = حُفظت الإعادة

# من يستخدم الميكروفون أو الكاميرا أو الشاشة
privacy-now = قيد الاستخدام الآن
privacy-now-more = قيد الاستخدام الآن · { $shown } من { $count }
privacy-recent = استُخدم مؤخرًا
privacy-microphone = الميكروفون
privacy-camera = الكاميرا
privacy-screen = الشاشة
privacy-display = الشاشة كاملة
privacy-window = نافذة واحدة
privacy-since = { $what } · منذ { $time }
privacy-since-early = { $what } · منذ { $time } أو قبل ذلك
privacy-past = { $what } · { $from } – { $until }
privacy-past-short = { $what } · { $time }
privacy-unknown = تطبيق غير معروف

# AirDrop. $name is that of a device.
airdrop-drop = أفلته هنا لإرساله
airdrop-preparing = جارٍ التحضير…
# This can take so long once after the computer has started.
airdrop-starting = جارٍ التشغيل… حتى دقيقتين
airdrop-searching = جارٍ البحث عن أجهزة…
airdrop-nobody-yet = لا أحد بعد. افتح المشاركة على iPhone
airdrop-choose = إرسال إلى
airdrop-asking = في انتظار { $name }
airdrop-sending = جارٍ الإرسال إلى { $name }
airdrop-sent = أُرسل إلى { $name }
airdrop-from = من { $name }
airdrop-copied = نُسخ · من { $name }
airdrop-items = { $count ->
    [two] عنصران
    [few] { $count } عناصر
   *[other] { $count } عنصرًا
}
airdrop-unnamed = جهاز بلا اسم
airdrop-unnamed-number = جهاز بلا اسم { $number }
airdrop-visible = جاهز للاستقبال
airdrop-everyone = يمكن لكل قريب الإرسال لمدة 10 دقائق
airdrop-everyone-always = يمكن لكل قريب أن يرسل إليك ملفات
airdrop-cancel = إلغاء
airdrop-close = إغلاق
airdrop-again = إعادة المحاولة
airdrop-stop = إيقاف
airdrop-no-radio = تعذر تشغيل AirDrop
airdrop-nobody = لم يُعثر على أي جهاز
airdrop-silent = لم يستجب. هل AirDrop مفتوح هناك؟
airdrop-declined = رُفض الطلب
airdrop-broken = فشل النقل
airdrop-too-large = أكبر من 2 غيغابايت
airdrop-unreadable = تعذرت قراءة هذا
