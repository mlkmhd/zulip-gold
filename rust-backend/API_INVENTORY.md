# موجودی مسیرهای HTTP برای مهاجرت به Rust

مبنای این فهرست `dd0b414ed1` است. روش و مسیر از [OpenAPI](../zerver/openapi/zulip.yaml)
و handler و alias از تنظیمات توسعهٔ
[Django](../zproject/urls.py)، [Tornado](../zproject/tornado_urls.py)
و [سرویس اعلان push](../zilencer/urls.py) استخراج شده‌اند. فعال بودن مسیرهای push
در استقرار به تنظیمات همان سرویس وابسته است.

- OpenAPI شامل ۱۷۱ عملیات در ۱۲۲ مدخل است. سه مدخل
  `/real-time`، `/rest-error-handling` و `/zulip-outgoing-webhook`
  نمونه‌های مستندات هستند. ۱۶۸ عملیات دیگر به handler ثبت‌شده نگاشت شدند.
  [آزمون تطبیق OpenAPI و مسیریابی](../zerver/tests/test_openapi.py)
- در جدول‌های مسیریابی، روش‌های صریح و روش مصرف‌شدهٔ مسیرهای مستقیم آمده‌اند.
  در `rest_dispatch`، `GET` به‌طور ضمنی `HEAD` دارد، مگر اینکه جداگانه
  تعریف شده باشد. `OPTIONS` پیش از احراز هویت با `204` و هدر `Allow`
  پاسخ داده می‌شود. روش نامعتبر پاسخ `405` می‌گیرد.
  [REST dispatcher](../zerver/lib/rest.py)
- ستون «مسیریابی» مسیر موجود برای هر عملیات OpenAPI را نشان می‌دهد.
  مسیر Rust آزمایشی باید جداگانه فعال شود. ادغام‌های جزئی PyO3 و
  اجرای توسعهٔ `/compatibility` در بخش وضعیت مهاجرت آمده‌اند.
  ممیزی وابستگی برای واژه‌های هشدار و خواندن متن‌های ذخیره‌شده
  در بخش‌های قرارداد آمده است.
- صفحات HTML، مسیرهای locale، افزونه‌های اختصاصی هر استقرار، SCIM و callbackهای
  SSO همچنان برای موجودی بعدی باقی‌اند.

## وضعیت مهاجرت

جدول‌ها ۱۶۸ از ۱۷۱ عملیات OpenAPI (۹۸٫۲٪) و ۱۸۶ از ۱۹۰ عملیات صریح
وب (۹۷٫۹٪) را با مسیر اختیاری Rust ثبت می‌کنند. فهرست‌ها هم‌پوشانی دارند؛
`HEAD` متناظر جداگانه شمرده نشده و این اعداد درصد کل backend نیستند.
سه مدخل دیگر OpenAPI نمونه‌های مستندات‌اند. در فهرست وب، بررسی
ضداسپم و زیردامنهٔ ثبت‌نام و صورتحساب به گام پنجم و وضعیت درون‌ریزی
سازمان به گام ششم تعلق دارند.
[برنامهٔ مهاجرت](MIGRATION_PLAN.md)

### خانواده‌های باقی‌ماندهٔ گام پنجم

| خانواده                           | مسیر یا محل ثبت                                                                                                                                                                | رفتار مرجع برای بازپخش                                                                                     |
| --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------- |
| ورود، نشست و بازیابی حساب         | `/login/`، `/accounts/login/`، `/accounts/logout/`، `/accounts/password/`                                                                                                      | انتخاب سازمان، ایجاد یا چرخش نشست، CSRF، تغییرمسیر و بازیابی رمز در `test_auth_backends` و `test_sessions` |
| ثبت‌نام و دعوت                    | `/register/`، `/join/<confirmation_key>/`، `/accounts/`، `/realm/register/` و `/new/`                                                                                          | مصرف پیوند تأیید و چالش، ایجاد حساب یا سازمان، صف و ایمیل در `test_realm_creation`                         |
| SSO و OAuth                       | `/accounts/login/sso/`، `/accounts/login/jwt/`، `/accounts/login/social/`، `/accounts/login/subdomain/`، مسیرهای `social_django.urls`، `/saml/metadata.xml` و callbackهای تماس | نشست و state، انتخاب backend و سازمان، رد callback نامعتبر و تغییرمسیر به کلاینت                           |
| SCIM                              | `/scim/v2/` و مسیرهای صریح ۵۰۱ در `zproject/urls.py`                                                                                                                           | محدودیت سازمان، توکن SCIM، فیلتر و صفحه‌بندی، تغییر کاربر و گروه و عوارض جانبی در `test_scim`              |
| صفحات و مسیرهای وابسته به استقرار | صفحهٔ اصلی، صفحهٔ دسکتاپ، کاتالوگ ادغام، `/api/`، `/policies/`، صورتحساب HTML، مسیرهای شرکتی، احراز هویت دومرحله‌ای و `EXTRA_INSTALLED_APPS`                                   | ترتیب resolver، پیشوند زبان، هدرها، قالب‌ها، تغییرمسیرها و مسیرهای شرطی در هر تنظیم استقرار                |

عبور آزمون‌های یک خانواده فقط همان دامنهٔ پشتیبانی‌شده را پوشش می‌دهد.
[تنظیمات آزمایشی ثبت‌نام و صورتحساب](README.md#stage-registration-and-self-hosted-billing)،
[ثبت درخواست و پیوند تأیید حساب یا سازمان](README.md#stage-signup-confirmation-writes)،
[فرم ناشناس تأیید ثبت‌نام](README.md#stage-anonymous-signup-confirmation-forms)،
[ثبت تکمیل ساخت سازمان و مالک آن](README.md#stage-organization-signup-completion-writes)،
[خواندن پیوندهای ثبت‌نام، دعوت و ساخت سازمان](README.md#stage-signup-confirmation-lookups)،
[بررسی نشانی ایمیل موجود در ثبت‌نام](README.md#stage-existing-email-lookups-during-signup)،
[بررسی دامنهٔ ایمیل ثبت‌نام](README.md#stage-signup-email-domain-checks)،
[خواندن شمارندهٔ سقف دعوت](README.md#stage-invitation-count-reads)،
[ثبت شمارندهٔ ارسال دعوت](README.md#stage-invitation-send-counts)،
[خواندن گیرندگان اعلان دعوت](README.md#stage-invitation-notification-audience-reads)،
[تغییرمسیر اعلان غیرفعال‌سازی برای سازمان فعال](README.md#stage-the-active-organization-deactivation-notice-redirect)،
[تغییرمسیر صفحه‌های معرفی وابسته به استقرار](README.md#stage-deployment-specific-landing-redirects)،
[خواندن فهرست دعوت‌های چندبارمصرف](README.md#stage-reusable-invitation-list-reads-in-django)،
[خواندن فهرست دعوت‌های ایمیلی](README.md#stage-email-invitation-list-reads-in-django)،
[ثبت رکورد تأیید دعوت](README.md#stage-invitation-confirmation-writes)،
[ثبت پیش‌ثبت‌نام و ارتباط‌های دعوت](README.md#stage-invitation-preregistration-writes)،
[ساخت دعوت‌نامهٔ چندبارمصرف](README.md#stage-multi-use-invitation-writes)،
[پاک‌کردن یادآوری دعوت](README.md#stage-invitation-reminder-cleanup)،
[ثبت لغو دعوت و ممیزی](README.md#stage-invitation-revocation-writes-in-django)،
[ثبت انقضای دعوت هنگام غیرفعال‌سازی کاربر](README.md#stage-invitation-expiry-on-user-deactivation)،
[خواندن پیوندهای تغییر ایمیل و فعال‌سازی دوبارهٔ سازمان](README.md#stage-email-change-and-organization-reactivation-confirmation-lookups)،
[خواندن تأییدیهٔ لغو اشتراک ایمیل](README.md#stage-email-unsubscribe-confirmation-lookups)،
[ثبت داده‌ها و ممیزی نخستین ورود](README.md#stage-first-login-profile-and-audit-writes)،
[خواندن پیش‌فرض‌های سازمان در فرم‌های ورود و ثبت‌نام](README.md#stage-realm-defaults-for-authentication-pages)،
[خواندن کانال‌های گروه‌های پیش‌فرض ثبت‌نام](README.md#stage-registration-stream-group-reads)،
[خواندن فهرست حساب‌ها در فرم ثبت‌نام](README.md#stage-registration-account-list-reads)،
[کپی قدم‌های راهنمای حساب مبدأ](README.md#stage-signup-onboarding-step-copies)،
[درج تاریخچهٔ پیام‌های حساب تازه](README.md#stage-signup-message-history-writes)،
[ثبت ستارهٔ پیام خوشامدگویی و وضعیت بنر](README.md#stage-signup-welcome-message-writes)،
[درج عضویت کانال و ممیزی حساب تازه](README.md#stage-signup-channel-subscription-writes)،
[درج عضویت گروه‌های دعوت‌نامه و ممیزی](README.md#stage-signup-invitation-group-membership-writes)،
[پاک‌سازی گیرندگان ایمیل‌های زمان‌بندی‌شده](README.md#stage-scheduled-email-recipient-cleanup)،
[ثبت تنظیمات ایمیل و ممیزی](README.md#stage-email-preference-and-audit-writes)،
[یافتن حساب‌ها در `/accounts/find/`](README.md#stage-account-discovery-lookups)،
[عضویت و ممیزی اولیه هنگام ساخت حساب](README.md#stage-initial-account-membership-and-audit-writes)،
[درج پروفایل هنگام ساخت حساب](README.md#stage-initial-account-profile-inserts)،
[ارسال درخواست صورتحساب به سرویس اعلان](README.md#send-mobile-notifications-to-the-push-bouncer-through-rust)،
[تأیید انتقال ثبت سرور](README.md#stage-registration-transfer-verification)،
[تغییرمسیر صفحهٔ اصلی برای بازدید ناشناس](README.md#stage-the-anonymous-home-login-redirect)،
[خروج از نشست مرورگر](README.md#stage-browser-logout)،
[خروج از نشست مرورگر با پیشوند زبان](README.md#stage-localized-browser-logout)،
[تغییرمسیر مرورگر با نشست فعال](README.md#stage-redirects-for-signed-in-browsers)،
[تغییرمسیر مرورگر با پیشوند زبان](README.md#stage-localized-browser-redirects)،
[انتخاب پیوند دانلود برنامهٔ دسکتاپ](README.md#stage-desktop-app-download-links)،
[صفحه‌های ورود و ثبت‌نام برای بازدید ناشناس](README.md#stage-anonymous-login-and-registration-pages)،
[صفحه‌های ورود و ثبت‌نام ناشناس با پیشوند زبان](README.md#stage-localized-anonymous-login-and-registration-pages)،
[فرم‌ها و صفحه‌های وضعیت بازیابی حساب](README.md#stage-anonymous-account-recovery-pages)،
[صفحه‌های بازیابی حساب با پیشوند زبان](README.md#stage-localized-anonymous-account-recovery-pages)،
[تغییرمسیر بازیابی گذرواژه روی دامنهٔ اصلی](README.md#stage-root-domain-password-reset-redirects)،
[تغییرمسیر بازیابی گذرواژه با پیشوند زبان روی دامنهٔ اصلی](README.md#stage-localized-root-domain-password-reset-redirects)،
[تولید توکن لینک بازیابی رمز](README.md#stage-password-reset-token-issuance)،
[تغییرمسیر دسکتاپ برای بازدید ناشناس](README.md#stage-anonymous-desktop-sign-in)،
[تغییرمسیر آغاز ورود از طریق SSO](README.md#stage-the-remote_user-sign-in-redirect)،
[تغییرمسیر آغاز ورود و ثبت‌نام OAuth](README.md#stage-oauth-sign-in-and-signup-redirects)،
[تغییرمسیر آغاز OAuth با پیشوند زبان](README.md#stage-localized-oauth-sign-in-and-signup-redirects)،
[کدگذاری پرس‌وجوی مجوز ارائه‌دهندگان OAuth](README.md#stage-provider-oauth-authorization-queries)،
[تولید و بررسی state نشست ارائه‌دهندگان OAuth](README.md#stage-provider-oauth-session-state)،
[فرادادهٔ عمومی SAML](README.md#stage-public-saml-metadata)،
[مصرف وضعیت ورود بین زیردامنه‌ها](README.md#stage-external-login-state-consumption)،
[ورود یک‌بارمصرف مرورگر بین زیردامنه‌ها](README.md#stage-one-time-browser-sign-in-handoff)،
[ذخیرهٔ وضعیت ورود بین زیردامنه‌ها](README.md#stage-external-login-state-writes)،
[خواندن پیوند هویت خارجی هنگام ورود و همگام‌سازی LDAP](README.md#stage-external-authentication-identity-lookups)،
[ثبت شناسهٔ هویت نزد ارائه‌دهندهٔ ورود و همگام‌سازی LDAP](README.md#stage-external-authentication-identity-writes)،
[بررسی ادعای ایمیل در JWT](README.md#stage-hs256-email-claim-verification)،
[ورود مرورگر با JWT و ثبت فعالیت](README.md#stage-browser-jwt-sign-in)،
[بررسی گذرواژهٔ ورود ایمیلی](README.md#stage-argon2-verification-for-email-sign-in)،
[ورود مرورگر با ایمیل و صدور نشست پایگاه داده و کش](README.md#stage-browser-email-sign-in)،
[ورود مرورگر با ایمیل و پیشوند زبان](README.md#stage-localized-browser-email-sign-in)،
[ساخت هش Argon2 هنگام تغییر گذرواژه](README.md#stage-argon2-hashing-for-password-changes)،
[کدگذاری نشست در موتور کش‌شدهٔ Django](README.md#stage-cached-session-encoding)،
[خواندن نشست امضاشده در موتور کش‌شدهٔ Django](README.md#stage-cached-session-decoding)،
[خواندن همزمان و غیرهمزمان نشست از PostgreSQL هنگام نبودن در کش](README.md#stage-cached-session-database-reads)،
[ثبت و به‌روزرسانی همزمان و غیرهمزمان نشست مرورگر](README.md#stage-cached-session-persistence)،
[رزرو کلید هنگام ایجاد یا چرخش همزمان و غیرهمزمان نشست](README.md#stage-cached-session-key-reservation)،
[حذف همزمان و غیرهمزمان نشست هنگام خروج یا چرخش کلید](README.md#stage-cached-session-database-deletion)،
[خواندن دسته‌ای نشست‌ها، وضعیت حساب‌ها و فهرست کاربران سازمان برای لغو نشست](README.md#stage-session-revocation-scans)،
[پاک‌سازی ردیف‌های نشست منقضی](README.md#stage-expired-session-cleanup)،
[ساخت پاسخ SCIM](README.md#stage-scim-resource-responses)،
[خواندن مستقیم و صفحه‌بندی فهرست کاربران و گروه‌های SCIM](README.md#stage-individual-scim-reads)،
[ساخت مستقیم حساب‌های عضو در SCIM](README.md#stage-scim-user-creation)،
[پاسخ ۵۰۱ مسیرهای تعریف‌شدهٔ SCIM](README.md#stage-explicit-scim-501-responses)،
[تغییر نام نمایشی کاربران SCIM](README.md#stage-scim-profile-name-changes)،
[تغییر نام نمایشی کاربران SCIM با PUT](README.md#stage-scim-profile-names-through-put)،
[تغییر نام و فعال‌سازی دوباره در یک PUT](README.md#stage-scim-profile-names-through-put)،
[تغییر نام و سپس فعال‌سازی دوباره در PATCH](README.md#stage-scim-profile-names-through-put)،
[فعال‌سازی دوبارهٔ حساب SCIM](README.md#stage-scim-user-reactivation)،
[غیرفعال‌سازی حساب SCIM](README.md#stage-scim-user-deactivation)،
[تغییر وضعیت حساب SCIM با PUT](README.md#stage-scim-active-updates-with-put)،
[تغییر نقش حساب غیرفعال در SCIM](README.md#stage-scim-role-changes-for-inactive-accounts)،
[تغییر مستقیم ایمیل کاربر در SCIM](README.md#stage-scim-delivery-email-changes)،
[ثبت ایمیل و ممیزی تغییر آن در SCIM و تأیید ایمیل](README.md#stage-delivery-email-writes)،
[ثبت عضویت و ممیزی هنگام تغییر نقش کاربر](README.md#stage-role-membership-and-audit-writes)،
[پاسخ رد DELETE کاربر SCIM](README.md#stage-the-scim-user-delete-response)،
[پاسخ DELETE گروه SCIM](README.md#stage-the-scim-group-delete-response)،
[ایجاد گروه‌ها در SCIM](README.md#stage-scim-group-creation)،
[تغییرنام گروه‌های SCIM](README.md#stage-scim-group-renames)،
[تغییر عضویت گروه‌های SCIM](README.md#stage-scim-group-membership-changes)،
[تغییر نام و عضویت در یک درخواست PUT گروه SCIM](README.md#stage-scim-group-replacement)،
[صفحات عمومی مستندات](README.md#stage-anonymous-documentation-pages)،
[صفحه‌های منفرد API، سیاست‌ها و ادغام](README.md#stage-individual-documentation-articles)،
[صفحه‌های ادغام با پیشوند زبان](README.md#stage-localized-integration-pages)،
[دریافت گزارش‌های سیاست امنیت محتوا از مرورگر](README.md#stage-browser-csp-reports)،
[بررسی آمادگی سرویس در `/health`](README.md#stage-the-deployment-readiness-route)،
[تغییرمسیر نشانی‌های قدیمی مستندات و ادغام‌ها](README.md#stage-legacy-documentation-redirects)،
[تغییرمسیر نشانی‌های قدیمی ادغام با پیشوند زبان](README.md#stage-localized-legacy-integration-redirects) و
[تغییرمسیر پیوندهای ثابت مستندات](README.md#stage-public-documentation-permalinks)

پایلوت `POST /api/v1/users/me/dm_conversations/pin` و نام مستعار وب
در listener مستقل و با بازپخش در محیط کامل Zulip تأیید شدند.
[قرارداد پایلوت](README.md#pin-direct-message-conversations-over-rust-http)

| عملیات یا جریان                                                                                                              | منطق اختیاری Rust                                                                                               | مسیر HTTP در توسعه و staging                                                      | مسیر پیش‌فرض استقرار |
| ---------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------- | -------------------- |
| `GET /api/v1/server_settings` با `HEAD` متناظر                                                                               | تنظیمات عمومی با PostgreSQL؛ درخواست ناشناس و نشست مرورگر پشتیبانی‌شده                                          | Rust مستقیم و nginx آزمایشی، بدون نام مستعار وب                                   | Django               |
| `GET /api/v1/calls/bigbluebutton/create` و alias وب با `HEAD`                                                                | ساخت پیوند ورود امضاشده با دادهٔ سازگار با امضاکنندهٔ Django                                                    | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/calls/constructorgroups/create` و `POST /api/v1/calls/nextcloud_talk/create` و aliasهای وب                     | ساخت اتاق با پیکربندی سرویس، اعتبارسنجی پاسخ و ثبت فعالیت و سهمیه                                               | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST` ساخت تماس Google Meet، Webex و Zoom و aliasهای وب                                                                     | توکن کاربر، ساخت جلسه و پاک‌سازی توکن ردشده با اعلان خصوصی                                                      | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/users/me` و `GET /json/users/me` با `HEAD` متناظر                                                               | Basic/session، PostgreSQL، آواتار در زمان درخواست، Redis و ثبت فعالیت RabbitMQ                                  | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `GET /api/v1/users/{user_id_or_email}/presence` و نام مستعار وب با `HEAD` متناظر                                             | شناسه یا ایمیل نمایشی، خواندن وضعیت حضور و تنظیم دسترسی سازمان، Redis و RabbitMQ                                | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `GET /api/v1/realm/presence` و نام مستعار وب با `HEAD` متناظر                                                                | وضعیت حضور قدیمی سازمان با تاریخچهٔ دو هفته‌ای، کنترل دسترسی، Redis و RabbitMQ                                  | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `POST /api/v1/users/me/presence` و alias وب                                                                                  | ثبت حضور، افزایش اتمیک cursor، خواندن وضعیت قابل‌مشاهده و اعلان ورود و فعالیت                                   | Rust و nginx آزمایشی با واگذاری ورودی پشتیبانی‌نشده به Django                     | Django               |
| `PATCH` و `DELETE /api/v1/users/me/profile_data` و alias وب                                                                  | اعتبارسنجی سطح دسترسی، نوشتن و حذف گروهی مقادیر و اعلان به بینندگان پروفایل                                     | Rust و nginx آزمایشی با واگذاری Markdown و ورودی پشتیبانی‌نشده به Django          | Django               |
| `POST /api/v1/typing` و `POST /api/v1/messages/{message_id}/typing` و aliasهای وب                                            | اعلان تایپ پیام تازه و ویرایش، دسترسی و مهلت ویرایش، تنظیم دریافت و سقف اعضای کانال                             | Rust و nginx آزمایشی با واگذاری ورودی پشتیبانی‌نشده به Django                     | Django               |
| `DELETE /api/v1/realm/emoji/{emoji_name}` و alias وب                                                                         | غیرفعال‌کردن با مجوز نویسنده یا مدیر، ممیزی، پاک‌سازی کش و رویداد سازمان                                        | Rust و nginx آزمایشی با واگذاری خطاهای اعتبارسنجی به Django                       | Django               |
| `POST /api/v1/realm/emoji/{emoji_name}` و alias وب                                                                           | افزودن ایموجی PNG برای مدیر مجاز، پردازش تصویر، ممیزی، پاک‌سازی کش و رویداد سازمان                              | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/users/me/subscriptions/properties` و `PATCH /api/v1/users/me/subscriptions/{stream_id}` و aliasهای وب          | تنظیم اشتراک فعال، ثبت مقدار قدیم و جدید و اعلان خصوصی پس از هر commit                                          | Rust و nginx آزمایشی با واگذاری فرم‌های پشتیبانی‌نشده به Django                   | Django               |
| `DELETE /api/v1/invites/{invite_id}` و `DELETE /api/v1/invites/multiuse/{invite_id}` و aliasهای وب                           | لغو دعوت‌نامه، حذف یادآوری ایمیلی، ممیزی و اعلان به دعوت‌کننده و مدیران                                         | Rust و nginx آزمایشی با واگذاری درخواست‌های پشتیبانی‌نشده به Django               | Django               |
| `POST /api/v1/invites` و alias وب                                                                                            | دعوت به یک نشانی ایمیل، انتخاب کانال، پیوند تأیید، ثبت شمارنده، یادآوری و رویداد                                | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/invites/{invite_id}/resend` و alias وب                                                                         | ارسال مجدد دعوت‌نامه در استقرار با ساخت سازمان بسته، شمارنده روزانه، زمان‌بندی یادآوری و صف ایمیل               | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST` و `DELETE /api/v1/default_streams` و عملیات گروه کانال‌های پیش‌فرض با aliasهای وب                                     | مجوز مدیر، ایجاد و تغییر کانال‌ها و گروه‌ها، ترتیب فهرست و رویداد اعضای فعال                                    | Rust و nginx آزمایشی با واگذاری حالت‌های پشتیبانی‌نشده به Django                  | Django               |
| `POST` و `DELETE /api/v1/users/me/muted_users/{muted_user_id}` و alias وب                                                    | بی‌صداکردن کاربر، ثبت خواندن، ممیزی، پاک‌سازی کش و رویداد خصوصی                                                 | Rust و nginx آزمایشی با واگذاری حالت‌های پشتیبانی‌نشده به Django                  | Django               |
| واکنش پیام در `POST` و `DELETE` و ساخت زیرپیام در `POST /api/v1/submessage` با aliasهای وب                                   | قفل پیام مجاز، انتخاب ایموجی، پاک‌سازی کش و رویداد مخاطبان و اعلان نویسنده                                      | Rust و nginx آزمایشی با واگذاری حالت‌های پشتیبانی‌نشده به Django                  | Django               |
| `POST /api/v1/messages/flags` و alias وب                                                                                     | پرچم‌های نمایش و خواندن، ایجاد رسید تاریخی با مجوز، ثبت شمارنده و حذف اعلان موبایل                              | Rust و nginx آزمایشی با واگذاری پرچم‌های پشتیبانی‌نشده به Django                  | Django               |
| `POST /api/v1/messages/flags/narrow` و alias وب                                                                              | انتخاب بازهٔ مجاز پیام، تغییر پرچم‌ها، شمار پیام‌ها و شناسه‌های ابتدا و انتهای بازه                             | Rust و nginx آزمایشی با واگذاری فیلترهای پشتیبانی‌نشده به Django                  | Django               |
| `POST /api/v1/mark_stream_as_read` و `POST /api/v1/mark_topic_as_read` و alias وب                                            | ثبت خواندن با کنترل دسترسی، به‌روزرسانی شمارنده‌های ساعتی و حذف اعلان موبایل                                    | Rust و nginx آزمایشی با واگذاری ورودی پشتیبانی‌نشده به Django                     | Django               |
| `POST /api/v1/mark_all_as_read` و alias وب                                                                                   | ثبت خواندن گروهی در بسته‌های ۲۰۰۰تایی، شمارنده‌های ساعتی و حذف اعلان موبایل                                     | Rust و nginx آزمایشی با واگذاری فرم‌های پشتیبانی‌نشده به Django                   | Django               |
| `PATCH /api/v1/settings`، تنظیمات نمایشی وب و aliasهای API و وب                                                              | تنظیمات بولی حساب، ثبت ممیزی، رویداد خصوصی و پاک‌سازی کش پروفایل                                                | Rust و nginx آزمایشی با واگذاری تنظیمات پشتیبانی‌نشده به Django                   | Django               |
| `GET /api/v1/users/me/subscriptions` و نام مستعار وب با `HEAD` متناظر                                                        | اشتراک‌های حساب جاری با سه حالت فهرست اعضا، کنترل دسترسی، Redis و RabbitMQ                                      | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `GET /api/v1/users/{user_id}` و نام مستعار وب با `HEAD` متناظر                                                               | پروفایل کاربر با شناسهٔ عددی، آواتار، کنترل دسترسی، Redis و RabbitMQ                                            | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `GET /api/v1/users/{email}` و نام مستعار وب با `HEAD` متناظر                                                                 | پروفایل کاربر با ایمیل و نام مستعار، آواتار، کنترل دسترسی، Redis و RabbitMQ                                     | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `PATCH /api/v1/users/{user_id}` و `PATCH /api/v1/users/{email}` و aliasهای وب                                                | تغییر نام حساب مدیر، کاربر غیرفعال یا ربات عادی با کنترل دسترسی و رویداد پروفایل                                | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/users/{user_id}/reactivate` و alias وب                                                                         | فعال‌سازی حساب انسانی با مجوز مدیر، بازگرداندن شمار مشترکان و ثبت ممیزی و رویداد                                | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `DELETE /api/v1/users/{user_id}`، `/api/v1/users/me` و `/api/v1/bots/{bot_id}` و aliasهای وب                                 | غیرفعال‌کردن حساب مجاز، حذف نشست‌ها و ایمیل‌های زمان‌بندی‌شده، پایان دعوت‌ها و رویداد مشترکان                   | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `DELETE /api/v1/users/me/avatar` و alias وب                                                                                  | بازنشانی آواتار حساب جاری به Gravatar یا تصویر ثابت، ممیزی و رویداد پروفایل                                     | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/users/me/avatar` و alias وب                                                                                    | ذخیرهٔ آواتار PNG و دو اندازهٔ خروجی با libvips، افزایش نسخه، ممیزی و رویداد پروفایل                            | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/users` و نام مستعار وب با `HEAD` متناظر                                                                         | فهرست کاربران، فیلتر شناسه، نمای عمومی وب محدود، Redis و RabbitMQ                                               | Rust مستقیم و nginx آزمایشی، با پایلوت جداگانه                                    | Django               |
| `POST /api/v1/users` و alias وب                                                                                              | ساخت حساب انسانی به درخواست مدیر مجاز، ثبت عضویت‌ها و ممیزی، ایمیل ثبت حساب و پیام خوش‌آمدگویی                  | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/users/me/alert_words` و `HEAD` متناظر                                                                           | Basic Auth، خواندن PostgreSQL، سهمیهٔ مشترک Redis و صف فعالیت RabbitMQ                                          | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی                                        | Django               |
| `GET /json/users/me/alert_words` و `HEAD` متناظر                                                                             | نشست امضاشدهٔ Django، CSRF روش‌های امن، سهمیه و فعالیت                                                          | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی با تنظیم نشست                          | Django               |
| `GET /api/v1/saved_snippets` و `HEAD` متناظر                                                                                 | Basic Auth، خواندن PostgreSQL، سهمیهٔ Redis و صف فعالیت RabbitMQ                                                | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی                                        | Django               |
| `GET /json/saved_snippets` و `HEAD` متناظر                                                                                   | نشست Django، رفتار CSRF روش‌های امن، سهمیه و فعالیت                                                             | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی با تنظیم نشست                          | Django               |
| `POST /json/saved_snippets`                                                                                                  | نشست Django، اعتبارسنجی CSRF، ثبت متن و audit، اعلان پس از commit                                               | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی با تنظیم نشست و پروتکل                 | Django               |
| `PATCH /json/saved_snippets/{saved_snippet_id}`                                                                              | نشست Django، CSRF از هدر، ویرایش با شرط مالکیت و اعلان پس از commit                                             | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی با تنظیم نشست و پروتکل                 | Django               |
| `DELETE /json/saved_snippets/{saved_snippet_id}`                                                                             | نشست Django، CSRF از هدر، حذف با شرط مالکیت و اعلان پس از commit                                                | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی با تنظیم نشست و پروتکل                 | Django               |
| `POST /api/v1/saved_snippets`                                                                                                | ثبت متن و audit، اعلان پس از commit                                                                             | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی                                        | Django               |
| `PATCH /api/v1/saved_snippets/{saved_snippet_id}`                                                                            | ویرایش با شرط مالکیت، اعلان پس از commit                                                                        | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی                                        | Django               |
| `DELETE /api/v1/saved_snippets/{saved_snippet_id}`                                                                           | حذف با شرط مالکیت، اعلان پس از commit                                                                           | Rust مستقیم، پروکسی توسعه یا nginx آزمایشی                                        | Django               |
| `POST /api/v1/users/me/alert_words` و alias وب                                                                               | اعتبارسنجی و پاک‌سازی، درج گروهی، پاک‌سازی کش و رویداد پس از commit                                             | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `DELETE /api/v1/users/me/alert_words` و alias وب                                                                             | تراکنش PostgreSQL، پاک‌سازی Memcached و رویداد پس از commit                                                     | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/drafts` و alias وب با `HEAD` متناظر                                                                             | شرط همگام‌سازی حساب، خواندن PostgreSQL و ارائهٔ گیرنده                                                          | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `DELETE /api/v1/drafts/{draft_id}` و alias وب                                                                                | حذف محدود به مالک و رویداد بعد از commit                                                                        | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `POST /api/v1/drafts` و alias وب                                                                                             | اعتبارسنجی شکل بسته، دسترسی گیرنده، ثبت گروه و پیش‌نویس، رویداد مالک                                            | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `PATCH /api/v1/drafts/{draft_id}` و alias وب                                                                                 | بررسی مالکیت و گیرنده، ویرایش اتمیک و رویداد مالک                                                               | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/realm/linkifiers` و alias وب با `HEAD` متناظر                                                                   | خواندن لینک‌سازهای سازمان با ترتیب اولویت از PostgreSQL                                                         | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| نوشتن و ترتیب‌دهی `/api/v1/realm/filters` و `/api/v1/realm/linkifiers` و aliasهای وب                                         | ایجاد و ویرایش الگوهای ساده، حذف، ترتیب‌دهی، ممیزی و پاک‌سازی کش                                                | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/realm/domains` و alias وب با `HEAD` متناظر                                                                      | خواندن دامنه‌های مجاز ایمیل سازمان از PostgreSQL                                                                | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `PATCH /api/v1/realm` و alias وب                                                                                             | تغییر تنظیمات بولی، متنی و عددی سازمان با بررسی مجوز، ممیزی و رویداد اعضای فعال                                 | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/realm/domains` و `PATCH` و `DELETE` روی `/api/v1/realm/domains/{domain}` و aliasهای وب                         | تغییر دامنه با مجوز مالک، ممیزی تراکنشی و رویداد اعضای فعال                                                     | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/realm/playgrounds` و `DELETE /api/v1/realm/playgrounds/{id}` و aliasهای وب                                     | تغییر محیط اجرای کد با مجوز مدیر، ممیزی و اعلان اعضای فعال                                                      | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/export/realm` و alias وب با `HEAD` متناظر                                                                       | فهرست خروجی سازمان برای مدیر با نشانی ذخیره‌سازی محلی                                                           | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/user_groups` و alias وب با `HEAD` متناظر                                                                        | فهرست گروه‌های سازمان با مجوز غیرمهمان، Basic/نشست، سهمیه و فعالیت                                              | Rust مستقیم و nginx آزمایشی با پایلوت خاموشِ پیش‌فرض                              | Django               |
| `GET /api/v1/user_groups/{user_group_id}/members` و `GET /api/v1/user_groups/{user_group_id}/subgroups` و aliasهای وب        | اعضا یا زیرگروه‌های مستقیم و بازگشتی با همان مجوز غیرمهمان، سهمیه و فعالیت                                      | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/user_groups/{user_group_id}/members/{user_id}` و alias وب با `HEAD` متناظر                                      | عضویت مستقیم یا بازگشتی کاربر فعال همان سازمان، Basic/نشست، سهمیه و فعالیت                                      | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/realm/profile_fields` و alias وب با `HEAD` متناظر                                                               | تعاریف مرتب‌شدهٔ فیلدهای پروفایل سازمان از PostgreSQL                                                           | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| نوشتن و ترتیب‌دهی `/api/v1/realm/profile_fields` و `/api/v1/realm/profile_fields/{id}` و aliasهای وب                         | تغییر تعریف فیلد پروفایل با مجوز مدیر، حذف مقادیر وابسته و اعلان اعضای سازمان                                   | Rust و nginx آزمایشی با واگذاری انواع پیچیده به Django                            | Django               |
| `GET /api/v1/navigation_views` و alias وب با `HEAD` متناظر                                                                   | تنظیمات شخصی نماهای ناوبری از PostgreSQL                                                                        | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `POST /api/v1/navigation_views` و alias وب                                                                                   | ثبت نما و ممیزی در PostgreSQL و رویداد مالک                                                                     | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `PATCH` و `DELETE /api/v1/navigation_views/{fragment}` و alias وب                                                            | ویرایش یا حذف نما، ممیزی و رویداد مالک                                                                          | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/attachments` و alias وب با `HEAD` متناظر                                                                        | فایل‌های مالک، پیام‌های مرتبط و مصرف فضای سازمان                                                                | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/realm/emoji` و alias وب با `HEAD` متناظر                                                                        | ایموجی سازمان و نشانی عمومی فایل و تصویر ثابت                                                                   | Rust مستقیم با تنظیم ریشهٔ نشانی یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی | Django               |
| `GET /api/v1/realm/icon` و `GET /api/v1/realm/logo` و aliasهای وب با `HEAD` متناظر                                           | تغییرمسیر آیکن و لوگوی روز یا شب با دادهٔ سازمان، Basic/نشست، سهمیه و فعالیت                                    | Rust مستقیم با تنظیم اختیاری و نقشهٔ nginx آزمایشی                                | Django               |
| `POST /api/v1/realm/icon` و `POST /api/v1/realm/logo` و aliasهای وب                                                          | فایل PNG محلی، نسخهٔ لوگوی روز و شب، مجوز مدیر، ممیزی، تازه‌سازی کش و رویداد                                    | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/channel_folders` و alias وب با `HEAD` متناظر                                                                    | پوشه‌های سازمان با فیلتر بایگانی و ترتیب نمایش از PostgreSQL                                                    | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `POST /api/v1/channel_folders/create` و `PATCH` روی `/api/v1/channel_folders` و `/api/v1/channel_folders/{id}` و aliasهای وب | ایجاد، ویرایش و ترتیب‌دهی پوشه با ممیزی و اعلان اعضای فعال                                                      | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/get_stream_id` و alias وب با `HEAD` متناظر                                                                      | شناسهٔ کانال مجاز همان سازمان از نام، Basic/نشست، سهمیه و فعالیت                                                | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/users/me/{stream_id}/topics` و alias وب با `HEAD` متناظر                                                        | تاریخچهٔ موضوع‌های مجاز با Basic Auth یا نشست، سهمیه و فعالیت                                                   | Rust مستقیم و nginx آزمایشی. بازدید بدون نشست در Django                           | Django               |
| `POST /api/v1/messages/render` و alias وب                                                                                    | پیش‌نمایش Markdown و صف تصویر بندانگشتی، بدون ثبت پیام و پیوند پیوست                                            | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/scheduled_messages` و alias وب                                                                                 | ایجاد پیام پشتیبانی‌شده در HTTP و درج گروهی در تراکنش Django                                                    | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/reminders` و alias وب                                                                                          | یادآوری پیام کانال و پیام مستقیم، بررسی دسترسی، نقل‌قول و ثبت رویداد خصوصی                                      | Rust و nginx آزمایشی برای پیام پشتیبانی‌شده در همان سازمان با واگذاری به Django   | Django               |
| `PATCH /api/v1/scheduled_messages/{scheduled_message_id}` و alias وب                                                         | تغییر زمان و ویرایش پیام ساده                                                                                   | Rust آزمایشی برای تغییر زمان و پیام ساده                                          | Django               |
| worker تحویل پیام‌های زمان‌بندی‌شده و یادآوری‌ها                                                                             | انتخاب و قفل کار آماده و ثبت نتیجه در PostgreSQL                                                                | پردازش Django با افزونهٔ اختیاری Rust                                             | Django               |
| `GET /api/v1/scheduled_messages` و alias وب با `HEAD` متناظر                                                                 | پیام‌های زمان‌بندی‌شدهٔ ارسال‌نشدهٔ کاربر از PostgreSQL                                                         | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/reminders` و alias وب با `HEAD` متناظر                                                                          | یادآوری‌های تحویل‌نشدهٔ کاربر از PostgreSQL                                                                     | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `DELETE /api/v1/scheduled_messages/{scheduled_message_id}` و alias وب                                                        | حذف پیام زمان‌بندی‌شدهٔ مالک و پیوندهای پیوست در یک تراکنش                                                      | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `DELETE /api/v1/reminders/{reminder_id}` و alias وب                                                                          | حذف یادآوری مالک و پیوندهای پیوست در یک تراکنش                                                                  | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `GET /api/v1/users/{user_id}/status` و alias وب با `HEAD` متناظر                                                             | خواندن وضعیت کاربر قابل‌مشاهده با Basic/نشست، سهمیه و فعالیت                                                    | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/users/{user_id}/subscriptions/{stream_id}` و alias وب با `HEAD` متناظر                                          | اشتراک فعال یک هدف قابل‌مشاهده در کانال قابل‌مشاهده، Basic/نشست، سهمیه و فعالیت                                 | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/users/{user_id}/channels` و alias وب با `HEAD` متناظر                                                           | شناسهٔ اشتراک‌های فعال هدف در کانال‌های قابل‌مشاهده، Basic/نشست، سهمیه و فعالیت                                 | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/streams/{stream_id}/members` و alias وب با `HEAD` متناظر                                                        | اعضای فعال کانال پس از مجوز metadata و بررسی مجزای دسترسی اعضا، Basic/نشست، سهمیه و فعالیت                      | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/streams/{stream_id}` و alias وب با `HEAD` متناظر                                                                | metadata مجاز کانال، گروه‌ها، نشانی تصویر و ترافیک هفتگی؛ Basic/نشست، سهمیه و فعالیت                            | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/bots` و `GET /api/v1/bots/{id}/api_key` و aliasهای وب با `HEAD` متناظر                                          | فهرست ربات‌های فعال مالک و کلید ربات با مجوز مدیریت، محدودیت سازمان و no-store                                  | Rust و nginx آزمایشی با واگذاری فهرست بدون سیاست آواتار به Django                 | Django               |
| `POST /api/v1/bots` و alias وب                                                                                               | ایجاد ربات از نوع Generic با کنترل مجوز گروه، تعیین مالک و ثبت ممیزی و رویداد                                   | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `PATCH /api/v1/bots/{id}` و alias وب                                                                                         | تنظیم کانال‌های ارسال و رویداد پیش‌فرض و اشتراک عمومی ربات، ممیزی و رویداد با رعایت دسترسی کانال خصوصی          | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/users/me/api_key/regenerate` و `POST /api/v1/bots/{id}/api_key/regenerate` با alias وب ربات                    | تولید کلید، ثبت ممیزی، پاک‌سازی نشست دستگاه و کش اعتبارسنجی، پیام حذف توکن‌های push                             | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/messages` و alias وب                                                                                           | ارسال پیام مستقیم و کانالی، کنترل مجوز و ثبت پیام، رسید، کش و رویداد مخاطبان                                    | Rust و nginx آزمایشی با واگذاری گیرندگان و حالت‌های پشتیبانی‌نشده به Django       | Django               |
| `POST /api/v1/messages/{message_id}/report` و alias وب                                                                       | گزارش متن سادهٔ کانال عمومی، تحویل در کانال خصوصی مدیران و تأیید خصوصی گزارش‌دهنده                              | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/register` و alias وب                                                                                           | تخصیص صف واقعی Tornado، وضعیت اولیهٔ انتخاب‌شدهٔ پیام، واژهٔ هشدار، متن ذخیره‌شده، ارسال زمان‌بندی‌شده و یادآور | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/users/me/onboarding_steps` و alias وب                                                                          | ثبت مرحلهٔ آشنایی، رویداد خصوصی و پیام زمان‌بندی‌شدهٔ ربات برای یادآور ویدیو                                    | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/mobile_push/test_notification` و alias وب                                                                      | اعلان آزمایشی APNs و FCM برای دستگاه‌های کاربر و تطبیق پاسخ پراکسی                                              | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/mobile_push/e2ee/test_notification` و alias وب                                                                 | رمزنگاری اعلان آزمایشی، پردازش تأیید پراکسی و ثبت وضعیت push                                                    | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/remotes/push/e2ee/register`                                                                                    | احراز هویت سرور، بررسی مالکیت سازمان، بازکردن محمولهٔ رمزنگاری‌شده و ثبت دستگاه                                 | Rust در بونسر آزمایشی با واگذاری به Django                                        | Django               |
| `POST /api/v1/jwt/fetch_api_key`                                                                                             | اعتبارسنجی JWT سازمان، بازگرداندن کلید حساب انسانی فعال و ثبت فعالیت                                            | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/fetch_api_key`                                                                                                 | اعتبارسنجی گذرواژهٔ Argon2 حساب انسانی فعال و تطبیق سهمیه و فعالیت                                              | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/zcommand` و alias وب                                                                                           | فرمان `ping` و تغییر پوسته و عرض صفحه با ثبت ممیزی و رویداد خصوصی                                               | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/dev_list_users` با `HEAD` متناظر                                                                                | فهرست حساب‌های فعال مخصوص توسعه بر اساس نقش، نشانی سازمان و سقف حساب‌های اضافی                                  | Rust در استقرار توسعه با واگذاری به Django                                        | Django               |
| `POST /api/v1/dev_fetch_api_key`                                                                                             | تبادل ورود توسعه و ثبت نشست امضاشده، کوکی CSRF و زمان ورود                                                      | Rust در استقرار توسعه با واگذاری به Django                                        | Django               |
| ثبت و حذف دستگاه مشتری در API و وب                                                                                           | احراز هویت Basic یا نشست، CSRF، بررسی مالکیت دستگاه و رویداد خصوصی                                              | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/realm/deactivate` و alias وب                                                                                   | غیرفعال‌سازی سازمان عادی به درخواست مالک، ممیزی، پاک‌سازی نشست و کار ایمیل مالک                                 | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/realm/test_welcome_bot_custom_message` و alias وب                                                              | پیام خصوصی آزمایشی مدیر با ربات خوش‌آمدگویی، ثبت رسید و رویداد بدون اعلان بیرونی                                | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `GET /api/v1/messages` و alias وب با `HEAD` متناظر                                                                           | صفحهٔ تاریخچه از روی رسید، شناسهٔ صریح، لنگر عددی و سقف دیدپذیری سازمان                                         | Rust و nginx آزمایشی با واگذاری حالت‌های پشتیبانی‌نشده به Django                  | Django               |
| `GET /api/v1/messages/matches_narrow` و alias وب با `HEAD` متناظر                                                            | تطبیق فیلترهای پیام بر اساس رسید و دسترسی کنونی، HTML ذخیره‌شده و عنوان موضوع                                   | Rust و nginx آزمایشی با واگذاری جست‌وجو و فیلتر پشتیبانی‌نشده به Django           | Django               |
| `GET /api/v1/messages/{message_id}` و alias وب با `HEAD` متناظر                                                              | دریافت پیام مجاز، متن خام یا HTML، رسید، واکنش، زیرپیام و پیوند خام عنوان موضوع                                 | Rust و nginx آزمایشی با واگذاری حالت‌های پشتیبانی‌نشده به Django                  | Django               |
| `GET /api/v1/messages/{message_id}/history` و alias وب با `HEAD` متناظر                                                      | تاریخچهٔ ویرایش براساس دسترسی و سیاست سازمان، شامل انتقال موضوع و کانال                                         | Rust و nginx آزمایشی با واگذاری diff محتوایی به Django                            | Django               |
| `GET /api/v1/messages/{message_id}/read_receipts` و alias وب با `HEAD` متناظر                                                | رسید خواندن مجاز پیام با اعمال تنظیمات حریم خصوصی در PostgreSQL، Basic/نشست، سهمیه و فعالیت                     | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/streams` و alias وب با `HEAD` متناظر                                                                            | فهرست کانال با فیلتر دیدپذیری، اشتراک و بایگانی؛ Basic/نشست، سهمیه و فعالیت                                     | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `GET /api/v1/export/realm/consents` و alias وب با `HEAD` متناظر                                                              | گواهی رضایت اعضای فعال همان سازمان فقط برای مدیر یا مالک؛ Basic/نشست، سهمیه و فعالیت                            | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `POST /api/v1/user_topics` و alias وب                                                                                        | تنظیم دیدپذیری موضوع با مجوز کانال و دو رویداد خصوصی پس از ثبت، Basic/نشست، سهمیه و فعالیت                      | Rust مستقیم و nginx آزمایشی با پایلوت جداگانه                                     | Django               |
| `PATCH /api/v1/users/me/subscriptions/muted_topics` و alias وب                                                               | mute و unmute قدیمی با نام یا شناسهٔ کانال و همان تراکنش و رویدادهای دیدپذیری                                   | Rust و nginx آزمایشی، واگذاری فرم‌های پشتیبانی‌نشده به Django                     | Django               |
| `POST /api/v1/users/me/status`، `POST /api/v1/users/{user_id}/status` و aliasهای وب                                          | متن وضعیت، انتخاب یا پاک‌کردن ایموجی و رویداد با مجوز مشاهدهٔ کاربر                                             | Rust و nginx آزمایشی با واگذاری به Django                                         | Django               |
| `POST /api/v1/register` و alias وب                                                                                           | قالب‌بندی وضعیت کاربران با `ZULIP_RUST_USER_STATUS` و پیش‌نویس‌ها با `ZULIP_RUST_DRAFT_SERIALIZATION`           | Django                                                                            | Django               |
| `GET /api/v1/bot_storage` و alias وب با `HEAD` متناظر                                                                        | خواندن همهٔ کلیدها یا کلیدهای درخواست‌شده برای ربات احرازشده                                                    | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `DELETE /api/v1/bot_storage` و alias وب                                                                                      | حذف اتمیک کلیدهای ربات احرازشده با `ZULIP_RUST_BOT_STORAGE_DELETES`                                             | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `PUT /api/v1/bot_storage` و alias وب                                                                                         | درج یا به‌روزرسانی گروهی با سهمیهٔ اتمیک و پرچم `ZULIP_RUST_BOT_STORAGE_UPDATES`                                | Rust مستقیم یا هدایت اختیاری در پروکسی توسعه و nginx آزمایشی                      | Django               |
| `POST /api/v1/channels/create` و alias وب                                                                                    | کانال عمومی یا خصوصی بدون مشترک اولیه، گروه‌های پیش‌فرض، پوشه، ممیزی و اعلان ایجاد                              | Rust آزمایشی با واگذاری به Django                                                 | Django               |
| `POST /api/v1/users/me/subscriptions` و aliasهای وب                                                                          | انتخاب رنگ هنگام ایجاد اشتراک با `ZULIP_RUST_STREAM_COLOR`                                                      | Django                                                                            | Django               |
| `GET /compatibility` و `HEAD /compatibility`                                                                                 | handler مستقل HTTP                                                                                              | Rust مستقیم یا از پروکسی با `--rust-http-port` برای میزبان اصلی                   | Django               |

پرچم‌ها با مقدار `1` فعال‌اند. این جدول مسیرهای مرتبط با HTTP را ثبت می‌کند.
برای محل پیاده‌سازی و تست‌های هر مؤلفه به [مستند تحویل](MIGRATION_HANDOFF.md) رجوع کنید.

## قرارداد ایجاد پیش‌نویس

listener مستقل با `ZULIP_RUST_DRAFT_POSTS=1` هر دو مسیر ایجاد را
می‌پذیرد. پس از احراز هویت و بررسی همگام‌سازی، Rust شکل کل بسته را
قبل از اثر جانبی بررسی می‌کند. قواعد گیرنده و ثبت گروه با افزونهٔ
Django مشترک‌اند. ساخت گروه تراکنش جداگانه دارد. درج پیش‌نویس‌ها و
ساخت دادهٔ رویداد یک تراکنش دارند و انتشار `drafts/add` فقط برای
مالک و پس از commit انجام می‌شود. [راه‌اندازی](README.md#create-drafts-through-rust)

`POST /api/v1/drafts` از Basic Auth و `POST /json/drafts` از نشست و CSRF
استفاده می‌کند. Django تنظیم همگام‌سازی را بررسی می‌کند. با
`ZULIP_RUST_DRAFT_DIRECT_ACCESS=1`، Rust ابتدا شناسه و سازمان، سپس
دسترسی مهمان و در پایان فعال بودن گیرندگان پیام مستقیم را بررسی می‌کند.
فهرست ربات‌های میان‌سازمانی از تنظیمات Django می‌آید. با
`ZULIP_RUST_DRAFT_CHANNEL_ACCESS=1`، Rust گیرندهٔ
کانال را با همان اتصال PostgreSQL بررسی می‌کند. با `ZULIP_RUST_DRAFT_INPUT=1`
بررسی شکل بسته به Rust سپرده می‌شود. Rust نوع و مسیر نخستین خطای شکل
را به قالب‌ساز فعلی Django می‌دهد. Rust آخرین مقدار فیلد تکراری و
دقت اعداد صحیح بزرگ را حفظ می‌کند. خطای خواندن JSON و ورودی نزدیک
سقف طول عدد صحیح به Pydantic سپرده می‌شود. با
`ZULIP_RUST_DRAFT_TIMESTAMP=1`،
Rust زمان هر پیش‌نویس را با دقت میکروثانیه گرد می‌کند. در حالت پرچم
`ZULIP_RUST_DRAFT_CREATION=1`، Rust پیش‌نویس‌های بررسی‌شده را با cursor
همان تراکنش در `zerver_draft` درج می‌کند و شناسه‌ها را به ترتیب درخواست
برمی‌گرداند. Django رویداد `drafts/add` را پس از commit فقط برای مالک
ارسال می‌کند. فهرست خالی باعث درج سطر نمی‌شود و رویداد خالی مبنا را حفظ
می‌کند. تست‌های ثبت، بازگشت تراکنش و رویداد در
[test_drafts.py](../zerver/tests/test_drafts.py) و
[DraftActionTest](../zerver/tests/test_events.py) هستند.

در ایجاد و ویرایش، `ZULIP_RUST_DRAFT_GROUPS=1` جست‌وجو یا ایجاد گروه پیام
مستقیم، گیرنده و عضویت‌های آن را به Rust می‌سپارد. بررسی دسترسی پیش از
ایجاد گروه و عضویت انجام می‌شود. Rust هش اعضای متمایز، شامل فرستنده، و
قید یکتایی سطر گروه را با نویسندهٔ Django مشترک دارد. تراکنش ساخت گروه
پیش از تراکنش درج پیش‌نویس است. شکست اعتبارسنجی شکل کل بسته پیش از
ایجاد گروه رخ می‌دهد. خطای معنایی در پیش‌نویس بعدی می‌تواند گروه قبلی
را باقی بگذارد و در آن حالت سطر یا رویداد پیش‌نویس ایجاد نمی‌شود.

با `ZULIP_RUST_DRAFT_SERIALIZATION=1`، قالب پیش‌نویس در پاسخ فهرست، وضعیت
اولیه و رویدادهای Django از همان کد Rust استفاده می‌کند که خواندن مستقل
به کار می‌برد. Django اعضای پیام مستقیم را از کش فعلی می‌گیرد.

## قرارداد ویرایش پیش‌نویس

listener مستقل با `ZULIP_RUST_DRAFT_PATCHES=1` هر دو مسیر ویرایش را
می‌پذیرد. پس از احراز هویت، CSRF مسیر وب و بررسی همگام‌سازی، Rust ابتدا
شکل ورودی و سپس مالکیت پیش‌نویس را بررسی می‌کند. اعتبارسنجی معنایی و ساخت
گروه پس از تأیید مالکیت انجام می‌شوند. به‌روزرسانی و ساخت رویداد در یک
تراکنش‌اند و انتشار `drafts/update` پس از commit فقط برای مالک است.
[راه‌اندازی و بازگشت](README.md#edit-drafts-through-rust)

در مسیر Django، `PATCH` همگام‌سازی و مالکیت پیش‌نویس را در Django بررسی می‌کند.
پرچم‌های شکل ورودی و دسترسی به گیرندهٔ کانال و پیام مستقیم برای ایجاد
و ویرایش مشترک‌اند. با `ZULIP_RUST_DRAFT_EDIT=1`، به‌روزرسانی متن،
عنوان، گیرنده و زمان در Rust با شرط شناسه و مالک انجام می‌شود. Django
از cursor همان تراکنش استفاده می‌کند و `drafts/update` را فقط پس از
commit به مالک می‌فرستد. اگر ساخت رویداد خطا بدهد، ویرایش لغو می‌شود.
[تست ویرایش](../zerver/tests/test_drafts.py) و
[فعال‌سازی](README.md#run-the-compatibility-checks)

## قرارداد فضای ذخیره‌سازی ربات

`GET`، `DELETE` و `PUT` برای `/api/v1/bot_storage` و `/json/bot_storage` فقط برای
ربات احرازشده اجرا می‌شوند. احراز هویت API با Basic Auth و احراز هویت وب
با نشست Django است. حذف و نوشتن وب CSRF را بررسی می‌کنند. هر سه عملیات
سهمیهٔ `api_by_user` و ثبت فعالیت `get_storage`، `remove_storage` یا
`update_storage` را دارند.

- خواندن رکوردهای `zerver_botstoragedata` را به مالک محدود می‌کند.
  حذف پارامتر `keys` یا مقدار JSON `null` به معنی خواندن همهٔ کلیدهاست.
  تکرار کلید در خواندن یک مقدار برمی‌گرداند. کلید ناموجود پاسخ `400` دارد.
- حذف بدون `keys` یا با `null` همهٔ رکوردهای مالک را پاک می‌کند. برای
  فهرست صریح، Rust سطرهای منطبق را قفل و حذف می‌کند، به شرطی که همهٔ
  کلیدها موجود و متمایز باشند. فهرست خالی اثری روی داده ندارد. حذف
  کش یا رویداد همگام‌سازی ندارد.
- `PUT` دیکشنری `storage` با کلید و مقدار رشته‌ای را می‌گیرد. اندازهٔ
  نهایی فضای ربات برحسب نویسه‌های Unicode بعد از جایگزینی محاسبه می‌شود.
  بررسی سهمیه و upsert گروهی در یک تراکنش‌اند. Django و Rust برای نوشتن
  و حذف از قفل تراکنشی PostgreSQL برای همان ربات استفاده می‌کنند. این
  عملیات کش یا رویداد همگام‌سازی ندارد. تغییر مسیر پروکسی فقط روی `PUT`
  مستقیم اعمال می‌شود.

[تست مقایسه](../zerver/tests/test_embedded_bot_system.py)،
[فعال‌سازی و بازگشت](README.md#read-bot-storage-through-rust)

## قرارداد واژه‌های هشدار

`GET`، `POST` و `DELETE` برای هر دو مسیر `/api/v1/users/me/alert_words`
و `/json/users/me/alert_words` به view مشترک می‌رسند. API از Basic Auth
با ایمیل و کلید API و alias وب از نشست Django استفاده می‌کند. درخواست وب
مشمول CSRF است. هر سه عملیات به کاربر احرازشده محدودند. اعتبار حساب، سازمان
و میزبان بررسی می‌شود و ربات webhook ورودی مجوز این عملیات را ندارد.
هر دو مسیر از محدودیت نرخ `api_by_user` استفاده می‌کنند. احراز هویت،
ثبت فعالیت کلاینت و محدودیت نرخ هم جزو رفتار مسیر خواندنی‌اند.
[مسیریابی REST](../zerver/lib/rest.py)، [احراز هویت و کلاینت](../zerver/decorator.py)،
[محدودیت نرخ](../zerver/lib/rate_limiter.py)

| عملیات         | داده و تغییرات پایگاه داده                                                                                                                             | کش و رویداد                                                                                                          | تست مرجع                                                                                                                |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `GET` و `HEAD` | خواندن `word` از `zerver_alertword` با شناسهٔ کاربر احرازشده. پاسخ `GET` آرایهٔ `alert_words` را با املای ذخیره‌شده و بدون مرتب‌سازی صریح برمی‌گرداند. | خود view کش واژه‌های سازمان را استفاده نمی‌کند و رویداد واژهٔ هشدار منتشر نمی‌کند.                                   | `test_json_list_default` و `test_json_list_nonempty`                                                                    |
| `POST`         | اعتبارسنجی طول حداکثر ۱۰۰ نویسه پیش از پاک‌سازی، حذف فاصله‌های دو سر و رشته‌های خالی، حذف تکرار بدون حساسیت به بزرگی حروف و درج گروهی واژه‌های جدید.   | پاک‌کردن کش فهرست واژه‌ها و automaton تطبیق سازمان. رویداد `alert_words` بعد از commit برای همان کاربر ارسال می‌شود. | `test_json_list_add`، `test_api_add_normalizes_and_deduplicates_alert_words`، `test_basics` و `test_alert_words_events` |
| `DELETE`       | مقایسهٔ ورودی lowercase پایتون با `Lower("word")` در PostgreSQL و حذف گروهی رکوردهای همان کاربر.                                                       | پاک‌کردن همان دو کش و ارسال رویداد `alert_words` برای همان کاربر بعد از commit.                                      | `test_json_list_remove`، `test_remove_words_bulk_case_insensitive`، `test_basics` و `test_alert_words_events`           |

منابع قرارداد و تست‌ها
[view](../zerver/views/alert_words.py)، [دسترسی داده](../zerver/lib/alert_words.py)،
[مدل و کش](../zerver/models/alert_words.py)، [تراکنش و رویداد](../zerver/actions/alert_words.py)،
[تست واژه‌ها](../zerver/tests/test_alert_words.py) و [تست رویدادها](../zerver/tests/test_events.py).

با `ZULIP_RUST_ALERT_WORDS=1`، Rust کوئری پارامتری حذف را روی cursor
تراکنش Django اجرا می‌کند. ورودی با `str.lower()` پایتون و مقدار ذخیره‌شده با
`lower` PostgreSQL مقایسه می‌شود. Django دو کش سازمان را با همان سازوکار
فضای نام استقرار پاک می‌کند و انتشار رویداد را به commit موکول می‌کند.
درخواست با فهرست خالی همچنان پاسخ و رویداد فهرست فعلی را می‌دهد.
[راهنمای پرچم](README.md)، [تست حذف](../zerver/tests/test_alert_words.py)

با `ZULIP_RUST_ALERT_WORD_CACHE=1`، Django پیشوندهای فعال و کلید نهایی
هر دو کش را محاسبه می‌کند و Rust آن‌ها را از Memcached محلی حذف می‌کند.
این پرچم مستقل از حذف گروهی است و برای یک Memcached محلی بدون احراز هویت
فعال می‌شود. خطای اتصال یا پاسخ نامعتبر به تراکنش برمی‌گردد.
[راهنمای پرچم کش](README.md#invalidate-alert-word-caches-through-rust)

فرمان `export_rust_alert_word_cache` از تنظیمات Django پیشوندهای فیزیکی
و آدرس Memcached را در یک فایل منتشر می‌کند. در صورت تنظیم
`ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST`، بررسی آمادگی Rust فایل جاری و
اتصال Memcached را اعتبارسنجی می‌کند.
[راهنمای انتشار فایل](README.md#share-djangos-alert-word-cache-namespace-with-zulip-http)

با `ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE`، سرویس مستقیم Rust آرایهٔ JSON رشته‌ها
را از فرم یا query می‌گیرد و با قواعد صادرشده از Python همان استقرار کوچک
می‌کند. حذف و پاک‌سازی کش در تراکنش اختصاصی انجام می‌شوند و پس از commit
رویداد `alert_words` فقط برای همان کاربر به صف `notify_tornado` می‌رود.
نسخهٔ وب از نشست و هدر `X-CSRFToken` استفاده می‌کند. در استقرار چندفرایندی،
فایل مسیر صف را مطابق تقسیم‌بندی Django مشخص می‌کند. هدایت اختیاری و بازگشت
مستقل حذف در پروکسی توسعه و nginx آزمایشی تأیید شدند. Tornado در آزمون
ایزوله رویداد را فقط به صاحب واژه تحویل داد.
[تنظیم و تست مسیر مستقیم](README.md#delete-alert-words-through-rust)

با `ZULIP_RUST_ALERT_WORD_POSTS=1`، Rust مسیر افزودن API و وب را هم سرو می‌کند.
این مسیر پیش از trim طول ورودی را می‌سنجد، تکرارها را با قواعد Python حذف
می‌کند و پس از درج، همان کش و رویداد `alert_words` را به‌روزرسانی می‌کند.
در وب، توکن فرم POST بر هدر مقدم است. بازگشت مستقل هدایت POST در پروکسی‌ها
و تحویل رویداد در Tornado آزمایشی تأیید شده‌اند.
[تنظیم و تست POST](README.md#add-alert-words-through-rust)

تست HTTP با دادهٔ commit‌شده در Django و Rust، رفتار فهرست خالی، واژهٔ Unicode،
کلید نامعتبر، سازمان نادرست، حساب غیرفعال و ربات webhook را برای مسیر API
بررسی کرد. در حالت بدون اعتبارنامه،
`Accept` بر انتخاب پاسخ JSON یا هدایت به صفحهٔ ورود اثر دارد و هدر
`WWW-Authenticate` پاسخ JSON با پیشوند مسیر عوض می‌شود. تستِ سهمیه در Redis مشترک و ثبت فعالیت در RabbitMQ برای مسیر API پاس شد.
تست نشست وب، اعتبار امضا و هش نشست، هدرهای کوکی و رفتار CSRF برای `GET` و `HEAD` پاس شد. `OPTIONS` در Django است.
[نتیجهٔ مقایسهٔ HTTP](MIGRATION_HANDOFF.md#برشهای-قبلی-http)
[خطاهای API](../api_docs/rest-error-handling.md)، [middleware](../zerver/middleware.py)

## قرارداد پیش‌نویس‌ها

`GET /api/v1/drafts` و `GET /json/drafts` فقط پیش‌نویس‌های کاربر احرازشده را
از `zerver_draft` برمی‌گردانند. خاموش بودن همگام‌سازی پاسخ `400` دارد.
`count` از تعداد پیش‌نویس‌های برگشتی تشکیل می‌شود. ترتیب SQL Django صعودی
برحسب زمان آخرین ویرایش است. کانال با شناسهٔ کانال و پیام مستقیم با شناسهٔ
عضوها برمی‌گردد. گیرندهٔ ناموجود به `type: ""` و `to: []` تبدیل می‌شود.
`HEAD` هدرها را بدون بدنه برمی‌گرداند. خواندن، رویداد پیش‌نویس منتشر نمی‌کند.
خواندن و حذف با هدایت اختیاری و بازگشت در پروکسی توسعه و nginx آزمایشی
تأیید شده‌اند. `DELETE` پس از بررسی همگام‌سازی فقط ردیف مالک را حذف می‌کند
و `drafts/remove` را پس از commit می‌فرستد. ایجاد و ویرایش پرچم‌های مستقل دارند.
[view](../zerver/views/drafts.py)، [پیاده‌سازی Rust](src/http/drafts.rs)،
[تست مقایسه](../zerver/tests/test_drafts.py)

## قرارداد لینک‌سازهای سازمان

`GET /api/v1/realm/linkifiers` و `GET /json/realm/linkifiers` لینک‌سازهای
سازمان حساب احرازشده را به ترتیب فیلد `order` برمی‌گردانند. Rust
`zerver_realmfilter` را مستقیم می‌خواند و قالب‌های جایگزین و فیلدهای
اختیاری را حفظ می‌کند. سهمیه و فعالیت از پیکربندی مشترک استفاده می‌کنند.
ایجاد، ویرایش، تغییر ترتیب و حذف لینک‌ساز در Django انجام می‌شوند.
[پیاده‌سازی](src/http/linkifiers.rs)، [تست مقایسه](../zerver/tests/test_realm_linkifiers.py)

## قرارداد دامنه‌های مجاز سازمان

`GET /api/v1/realm/domains` و `GET /json/realm/domains` مقدارهای `domain`
و `allow_subdomains` را برای سازمان حساب احرازشده برمی‌گردانند. Rust
`zerver_realmdomain` را از PostgreSQL می‌خواند. مانند کوئری Django، ترتیب
صریحی تعریف نشده است. سهمیه و فعالیت از پیکربندی مشترک استفاده می‌کنند.
عملیات نوشتن در Django انجام می‌شوند.
[پیاده‌سازی](src/http/realm_domains.rs)، [تست مقایسه](../zerver/tests/test_realm_domains.py)

## قرارداد فیلدهای سفارشی پروفایل سازمان

`GET /api/v1/realm/profile_fields` و `GET /json/realm/profile_fields`
تعاریف سازمان حساب احرازشده را بر اساس `order` از
`zerver_customprofilefield` برمی‌گردانند. `field_data` رشتهٔ ذخیره‌شده
است و دو کلید `display_in_profile_summary` و `use_for_user_matching`
فقط در حالت true می‌آیند. مقادیر شخصی در جدول جداگانه نگه‌داری می‌شوند.
[پیاده‌سازی](src/http/custom_profile_fields.rs)،
[تست مقایسه](../zerver/tests/test_custom_profile_data.py)

## قرارداد نماهای ناوبری

`GET /api/v1/navigation_views` و `GET /json/navigation_views` بر اساس
شناسهٔ کاربر احرازشده از `zerver_navigationview` می‌خوانند. هر نما
`fragment`، `is_pinned` و `name` دارد. نام نمای داخلی می‌تواند
`null` باشد. ترتیب صریحی در قرارداد Django تعریف نشده است.
[پیاده‌سازی](src/http/navigation_views.rs)،
[تست مقایسه](../zerver/tests/test_navigation_views.py)

ایجاد نما در `POST /api/v1/navigation_views` و مسیر وب به‌صورت اختیاری
در Rust اجرا می‌شود. `fragment` و نام کوتاه‌شده از فاصله‌های ابتدا و انتها پس از
اعتبارسنجی ذخیره می‌شوند. نمای داخلی نام سفارشی ندارد. ثبت نما و audit
با نوع `NAVIGATION_VIEW_CREATED` و دادهٔ `fragment` در یک تراکنش انجام
می‌شوند. پس از commit رویداد `navigation_view/add` فقط به مالک می‌رسد.
قید پایگاه داده تکرار `(user, fragment)` را محدود می‌کند. Rust نوشتن هم‌زمان برای یک کاربر را پیش از بررسی نام تکراری قفل می‌کند.
Django نام تکراری را در view بررسی می‌کند و رقابت بین دو پیاده‌سازی
با محدودیت یکتایی نام در پایگاه داده پوشش داده نمی‌شود.
[view](../zerver/views/navigation_views.py)،
[تراکنش و رویداد](../zerver/actions/navigation_views.py)

`PATCH` فیلدهای اختیاری `name` و `is_pinned` را می‌پذیرد و برای هر
فیلد ارسال‌شده یک audit با مقدار قبلی و جدید ثبت می‌کند. درخواست
خالی رویداد `update` با `data` خالی می‌فرستد. `DELETE` نما و audit
را در یک تراکنش تغییر می‌دهد و سپس رویداد `remove` می‌فرستد. هر دو
روش فقط به fragment مالک دسترسی دارند. رقابت دو حذف از دو فرایند Rust
فقط یک audit و یک رویداد ایجاد کرد. هدایت مسیر جزئیات مستقل از مسیر
فهرست است.
[راهنمای مسیرهای جزئیات](README.md#edit-and-delete-navigation-views-through-rust)

## قرارداد فایل‌های آپلودشده

`GET /api/v1/attachments` و `GET /json/attachments` فایل‌های مالک
و `message_ids` مرتبط را برمی‌گردانند. مصرف فضای سازمان از آخرین
`upload_quota_used_bytes::day` بدون زیرگروه و مجموع اندازهٔ فایل‌های
پس از مرز آن، با احتساب خود مرز، محاسبه می‌شود. بدون snapshot،
مجموع اندازهٔ همهٔ فایل‌های سازمان استفاده می‌شود. Rust خواندن را
از یک snapshot در PostgreSQL انجام می‌دهد.
[پیاده‌سازی](src/http/attachments.rs)،
[تست مقایسه](../zerver/tests/test_attachments.py)

### وضعیت تصویر بندانگشتی

`GET /api/v1/thumbnail/status/{realm_id_str}/{filename}` و مسیر متناظر
وب در پروفایل بومی پیوست‌ها به Rust می‌روند. handler مجوز را بررسی
می‌کند، دیدپذیریِ محاسبه‌نشدهٔ پیوست را تازه می‌کند و آمادگی را با
فرادادهٔ ذخیره‌شدهٔ تصویر می‌سنجد. پیوست ناموجود، بدون مجوز یا
بدون رکورد تصویر، خطای یکسانی می‌دهد.
در همین پروفایل، پردازشگر Rust برای PNG، JPEG، GIF، WebP، TIFF، AVIF و HEIC، نسخهٔ WebP
را روی فضای پیوست‌ها می‌نویسد و ابعاد و اندازه را در PostgreSQL ثبت
می‌کند. برای GIF و WebP متحرک، نسخه‌های WebP ثابت و متحرک ساخته می‌شوند.
برای TIFF و HEIC یک نسخهٔ WebP بزرگ‌تر هم برای نمایش در کارخواه ساخته می‌شود.
پیام‌های تازهٔ بومی تصویرِ پیوست را درون متن یا پیش‌نمایش پیوند
نمایش می‌دهند و پس از ذخیرهٔ پیام برای نسخه‌های آماده‌نشده کار
صف می‌کنند.
ویرایش پیام با حفظ همان پیوست‌ها، ارتباط فایل‌ها با پیام را نگه
می‌دارد و پیش‌نمایش تصویر را دوباره می‌سازد.
ارسال زمان‌بندی‌شده نیز پیوست تصویری و پیش‌نمایش آن را در پیام
ارسال‌شده حفظ می‌کند.
جای‌نگهدار تصویر در پیام‌های مرتبط پس از آماده‌شدن نسخه جایگزین
می‌شود. گیرندگان پیام زنده، رویداد تغییر نمایش بدون ویرایش متن را
دریافت می‌کنند.
اگر قالب یا اندازهٔ درخواست‌شده در فهرست خروجی‌ها نباشد، Rust نزدیک‌ترین
نسخهٔ ثبت‌شده را با توجه به پویایی، قالب، هدر Accept، عرض و اندازهٔ
فایل انتخاب می‌کند.
[پیکربندی و بازپخش](README.md#check-thumbnail-readiness-through-rust)

## قرارداد ایموجی‌های سفارشی

`GET /api/v1/realm/emoji` و `GET /json/realm/emoji` فقط ایموجی‌های
سازمان حساب احرازشده با `file_name` ثبت‌شده را نمایش می‌دهند. پاسخ هم
رکورد فعال و هم غیرفعال را شامل می‌شود. نشانی دانلود و تصویر ثابت
از ریشهٔ عمومی ذخیره‌سازی Django ساخته می‌شود. هر دو حالت ذخیره‌سازی
محلی و S3 با CDN در آزمون مقایسه پوشش داده شدند.
[پیاده‌سازی](src/http/realm_emoji.rs)،
[تست مقایسه](../zerver/tests/test_realm_emoji.py)

## قرارداد پوشه‌های کانال

`GET /api/v1/channel_folders` و `GET /json/channel_folders` پوشه‌های
سازمان حساب احرازشده را از `zerver_channelfolder` بر اساس `order`
برمی‌گردانند. `include_archived` به‌طور پیش‌فرض false است و فقط یک
مقدار بولی JSON می‌پذیرد. آخرین مقدار پارامتر تکراری اعمال می‌شود.
`ignored_parameters_unsupported` و خطاهای نوع و نحو JSON با Django
مقایسه شده‌اند. پاسخ HTML ذخیره‌شدهٔ توضیح، شناسهٔ اختیاری سازنده و
ثانیهٔ زمان ایجاد را حفظ می‌کند.
[پیاده‌سازی](src/http/channel_folders.rs)،
[تست مقایسه](../zerver/tests/test_channel_folders.py)

## قرارداد پیام‌های زمان‌بندی‌شده و یادآوری‌ها

`GET /api/v1/scheduled_messages` و `GET /api/v1/reminders` و مسیرهای
متناظر وب فقط رکوردهای تحویل‌نشدهٔ نوع درخواست‌شده را برای کاربر و
سازمان احرازشده از `zerver_scheduledmessage` بر اساس زمان ارسال
برمی‌گردانند. موارد ناموفق در فهرست می‌مانند. پیام کانال شناسهٔ کانال
و عنوان دارد. پیام مستقیم فهرست گیرنده‌ها را از جدول عضویت می‌سازد و
در پیام به خود، شناسهٔ مالک را نگه می‌دارد. یادآوری شناسهٔ پیام مرجع
را برمی‌گرداند.

`DELETE` در هر دو خانواده فقط ردیف هم‌نوع متعلق به فرستنده را حذف
می‌کند و برای شناسهٔ ناموجود، متعلق به کاربر دیگر یا نوع دیگر `404`
می‌دهد. پیوندهای همان ردیف در `zerver_attachment_scheduled_messages`
در همان تراکنش پاک می‌شوند. رکورد پیوست و پیوندهای دیگر آن حفظ می‌شوند.
مسیر وب نشست و CSRF را بررسی می‌کند. پس از commit یک رویداد
`scheduled_messages/remove` یا `reminders/remove` به مالک ارسال می‌شود.
فعال‌سازی و بازگشت هر مسیر مستقل است. Django درخواست‌های `POST` و
`PATCH` را احراز هویت و اعتبارسنجی می‌کند و Markdown و پیوست‌ها را
پردازش می‌کند. `ZULIP_RUST_SCHEDULED_JOB_INPUT=1` خواندن شناسه، زمان،
گیرنده و مقدار بولی را برای JSON معتبر به Rust می‌سپارد. قالب پاسخ
خطا و اعداد خارج از بازهٔ ۶۴بیتی در Pydantic می‌مانند.
[پرچم ورودی](README.md#parse-scheduled-job-input-through-rust)

پس از تجزیهٔ JSON، پل Rust می‌تواند زمان تحویل ایجاد و ویرایش پیام
زمان‌بندی‌شده و ایجاد یادآوری را با دقت میکروثانیه بررسی کند. شکل
گیرنده در `POST` پیام زمان‌بندی‌شده بعد از زمان تحویل بررسی می‌شود.
در `PATCH` ابتدا ردیف متعلق به مالک قفل می‌شود و سپس شکل گیرنده
با همان اعتبارسنج بررسی می‌شود.
Django ترتیب حذف شناسه‌های تکراری، کنترل مجوز، ترجمهٔ خطاها و
پردازش Markdown را مدیریت می‌کند. برش بدنه، عادی‌سازی عنوان موضوع
و حصار و محدودیت طول نقل‌قول یادآوری پرچم‌های جداگانه دارند.
قالب فیلدهای فهرست و رویدادهای افزودن و ویرایش Django با پرچم
اختیاری از نوع‌های پاسخ HTTP مستقل Rust استفاده می‌کند.
یافتن یا ساخت گروه پیام مستقیم و عضویت‌های آن می‌تواند از همان
پیاده‌سازی Rust پیش‌نویس‌ها استفاده کند. پیش‌فرض `read_by_sender` بر
اساس نوع کلاینت هم پرچم جداگانه دارد.
[پرچم‌های اعتبارسنجی و متن](README.md#validate-scheduled-jobs-and-prepare-message-text-through-rust)

در ایجاد، ویرایش و بررسی دوباره هنگام تحویل، پرچم
`ZULIP_RUST_SCHEDULED_SEND_PERMISSIONS` خواندن گروه‌های تودرتو، وجود
موضوع، اشتراک مشترک برای مهمان و سابقهٔ پیام‌های ارسال‌شده را به Rust
واگذار می‌کند. ارزیابی نقش گروه‌های سیستمی پیام مستقیم، سیاست موضوع
کانال و تشخیص کانال خالی ربات هم از همین پرچم استفاده می‌کنند. Django
ترتیب کنترل‌ها، ترجمهٔ خطاها و اعلان محدودشدهٔ مالک ربات را حفظ می‌کند.
`ZULIP_RUST_REMINDER_ACCESS` دریافت پیام و دسترسی به محتوای کانال محدود
را هنگام ایجاد و تحویل یادآوری از همان اتصال پایگاه داده بررسی می‌کند.
اگر دسترسی از بین برود، worker متن ذخیره‌شده را می‌فرستد.
`ZULIP_RUST_SCHEDULED_ATTACHMENTS` پیوند پیوست‌های مجاز را در تراکنش
ایجاد یا ویرایش ثبت یا حذف می‌کند. `ZULIP_RUST_MARKDOWN_UPLOAD_PATHS`
شناسهٔ پیوست را از شکل‌های رایج پیوند محلی استخراج می‌کند.
`ZULIP_RUST_SCHEDULED_ATTACHMENT_ACCESS` پیش از اتصال فایل، دریافت
پیام مستقیم، اشتراک فعال، سابقهٔ خصوصی و گروه‌های تودرتوی دسترسی
محتوا را بررسی می‌کند. بازسازی کش دیدپذیری در همان تراکنش انجام
می‌شود. با روشن بودن هر دو پرچم پیوست، مالکیت و دسترسی عمومی و قفل
پیش از ثبت پیوند هم در Rust بررسی می‌شوند. تغییر دیدپذیری هنگام
تحویل در Django است. `ZULIP_RUST_MARKDOWN_UPLOAD_PATHS` مسیرهای محلی
با نام Unicode را هم به‌صورت بومی استخراج می‌کند.
`ZULIP_RUST_URL_FRAGMENTS` کدگذاری بخش‌های پیوند کانال
و موضوع و مرتب‌سازی شناسه‌های پیام مستقیم را برای ساخت پیوند یادآوری
انجام می‌دهد. با `ZULIP_RUST_REMINDER_CONTEXT`، اعتبارسنجی یادداشت،
تشخیص محتوای widget، قالب پیوند موضوع و ترتیب mentionهای بی‌اعلان
در Rust انجام می‌شوند؛ ترجمه و بازیابی دادهٔ زمینه در Django می‌مانند.
[پرچم‌های مجوز، یادآوری و پیوست](README.md#check-scheduled-send-permissions-and-resolve-upload-paths-through-rust)

داده‌های آماده‌سازی Markdown پرچم‌های مستقل دارند: تطبیق واژه‌های
هشدار، استخراج نام کانال و موضوع، استخراج mentionهای کاربر و گروه،
خواندن اعضای فعال گروه‌های تودرتو، تجزیهٔ حصار Markdown و انتخاب
لنگر موضوع. تجزیهٔ حصار بین پیش‌پردازش بلوک و فهرست و بستن
نقل‌قول مشترک است. پرچم‌های `ZULIP_RUST_MARKDOWN_LISTS`،
`ZULIP_RUST_MARKDOWN_BLOCKS` و `ZULIP_RUST_MARKDOWN_WHITESPACE`
جداکننده‌های فهرست، nesting حصار و نرمال‌سازی فاصله و پایان خط را
در Rust انجام می‌دهند. ارث‌بری زبان در نقل‌قول، reset در spoiler و
پشتهٔ باز برای تکمیل نقل‌قول حفظ می‌شوند. پرچم
`ZULIP_RUST_MARKDOWN_QUOTE_MENTIONS` ذکرهای داخل نقل‌قول را بی‌اعلان
می‌کند و `ZULIP_RUST_MARKDOWN_INLINE_MENTIONS` متن، ویژگی‌های span
و دادهٔ اعلان را برای گیرندگانِ از قبل حل‌شده می‌سازد. دیدپذیری کاربر،
تطبیق نام و شناسه، نام ترجمه‌شدهٔ گروه سیستمی و escape نهایی در
Python هستند. برای سابقهٔ
خصوصی، ترتیب رسیدهای کاربر حفظ می‌شود؛ متن ناشناس لنگر پیام را
نمی‌بیند. رندر HTML، کنترل مجوز اعلان گروه و wildcard و پیش‌نمایش‌ها
هنوز در Django هستند. این پل‌ها عملیات HTTP مستقل جدیدی اضافه
نمی‌کنند. [پرچم‌های Markdown](README.md#prepare-reminder-context-and-markdown-mention-data-through-rust)

پل PyO3 می‌تواند درج رکورد و به‌روزرسانی پیش از تحویل را
در تراکنش Django انجام دهد. ویرایش فقط زمان، سطر هم‌نوع متعلق به
فرستنده را در یک دستور قفل و به‌روزرسانی می‌کند و خطای تحویل قبلی
را پاک می‌کند. worker می‌تواند سطر آماده را به ترتیب
شناسه قفل کند و نتیجهٔ ارسال را در همان تراکنش با Rust ثبت کند.
[پرچم‌های عملیات پایگاه داده](README.md#run-scheduled-job-database-operations-through-rust)

پایلوت HTTP در هر دو مسیر API و مرورگر می‌تواند زمان ارسال را تغییر دهد.
پاسخ موفق ایجاد، ویرایش یا تغییر زمان، نام پارامترهای پشتیبانی‌نشده را
در `ignored_parameters_unsupported` به ترتیب و بدون تکرار برمی‌گرداند.
در `PATCH` مقدار `read_by_sender` تغییر نمی‌کند و `client` فقط از نشانی
درخواست خوانده می‌شود. در نبود آن، کلاینت از روی User-Agent تعیین می‌شود.
برای پیام‌های مستقیم ساده، ایجاد و ویرایش متن، تغییر گیرنده و مدیریت
پیوند اسناد محلی از جمله فایل‌های متنی، PDF و CSV هم در Rust اجرا می‌شود.
پیوند فایل‌های کد و تنظیمات مانند `.rs` و `.toml` نیز پشتیبانی می‌شود.
در پیوندهای دانلود، بخش‌های پرس‌وجو و نشانک در HTML می‌مانند. شناسهٔ
پیوست فقط از مسیر فایل گرفته می‌شود و فاصلهٔ کدشدهٔ `%20` حفظ می‌شود.
Rust مسیرهای تکراری پیوست را در کل پیام حذف می‌کند و اطلاعات دسترسی
سازمان را برای همهٔ فایل‌های جدید با یک پرس‌وجو به‌روز می‌کند. در مرحلهٔ
اتصال پیوست‌ها، مجوز هر فایل خصوصی جداگانه بررسی می‌شود. سقف ۱۶ مسیر
برای سندها و تصاویر برداشته شده است. محدودیت ۲۴ نشانی یکتا خارج از نقل‌قول
فقط بر نمایش خودکار پیش‌نمایش‌ها اثر دارد.
با تنظیم `ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW` مطابق تنظیمات سایت،
Rust برای هر تصویر در انتظار پردازش یک کار به صف `thumbnail` می‌فرستد.
پیوند داخل کد هم می‌تواند این کار را ایجاد کند. برای پیوند تصویر محلی در پاراگراف،
اگر سایت و سازمان اجازه بدهند، ابعاد و نوع فایل در جایگاه موقت تصویر
نمایش داده می‌شوند. برای تصویر آماده، نسخهٔ ثابت یا متحرک WebP طبق تعداد
فریم انتخاب می‌شود. در صورت نیاز به تبدیل قالب، بزرگ‌ترین نسخه بر اساس
مساحت واقعی پیکسل‌ها انتخاب می‌شود. نگارش صریح `![عنوان](نشانی)` حتی با
خاموش بودن پیش‌نمایش خودکار در هر جای متن پشتیبانی می‌شود.
برای پیوست صوتی محلی، همین نگارش با عنوان یا بدون عنوان پخش‌کننده
می‌سازد. نوع محتوای ذخیره‌شده برای فایل در همان سازمان ملاک است.
اگر نشانی کامل با اطلاعات تصویر یا صوت سازگار نباشد، نگارش اصلی در
متن باقی می‌ماند و مجوز پیوست همچنان بر اساس مسیر فایل سنجیده می‌شود.
پیش‌نمایش خودکار پیوند ویدیو با پسوندهای MP4، MPG4، M4V، MOV، QT و WebM
از تنظیمات پیش‌نمایش تصویر سایت و سازمان پیروی می‌کند. در پیوند محلی
تشخیص ویدیو با کل نشانی و با حذف یک پسوند فشرده‌سازی انجام می‌شود.
شناسهٔ فایل فقط از مسیر گرفته می‌شود. در مسیرهای محلی قابل تشخیص،
پیوست بدون پسوند یا با پسوند ناشناخته هم قابل ثبت است.
پیش‌نمایش پیوندهای تیتر و جدول در پایان پیام و پیش‌نمایش پیوند فهرست در همان
آیتم قرار می‌گیرد. نشانی باید دست‌کم یک بار بیرون از نقل‌قول بیاید. در صورت
تکرار، اولین پیوند در کمترین عمق درخت HTML محل پیش‌نمایش را مشخص می‌کند.
با بیش از ۲۴ نشانی متمایز بیرون از نقل‌قول، پیش‌نمایش خودکار حذف می‌شود.
با تنظیم `ZULIP_RUST_SCHEDULED_REALM_URLS`، پیوند کامل فایل با میزبان و
پورت همان سازمان نیز پشتیبانی می‌شود. هنگام افزودن فایل خصوصی، عضویت،
دسترسی به تاریخچه، دریافت پیام و مجوز گروه بررسی می‌شوند. در هر خط می‌توان
چند بخش تأکید، خط‌خورده، کد و پیوند فایل را ترکیب کرد. پیوندهای داخل کد
یا بخش حذف‌شدهٔ پیام بلند به پیوست‌ها اضافه نمی‌شوند. تیترهای یک تا
شش سطحی، خط افقی و پیوند سند در تیتر پشتیبانی می‌شوند. تبدیل پایان
خط‌های CRLF و CR به LF هنگام رندر، متن ذخیره‌شده را تغییر نمی‌دهد.
در متن چندزبانه، اعراب فارسی و عربی و نشانه‌های ترکیبی حفظ می‌شوند.
تاریخ‌های خط‌تیره‌دار، درصد و عملگرهای حسابی نیز پشتیبانی می‌شوند.
اگر نشانه‌هایی مانند `@team` و `#tag` با منشن یا لینک‌ساز سازمان تطابق
نداشته باشند، به شکل متن عادی نمایش داده می‌شوند.
عنوان و مسیر پیوست نیز حروف و اعداد یونیکد را می‌پذیرند.
برای نشانی وب و ایمیل، Rust پیوند خودکار می‌سازد. نشانی کامل پیوست
همان سازمان با بررسی مجوز به پیام متصل می‌شود و متن داخل کد به شکل
اولیه می‌ماند. پردازش پیش‌نمایش لینک وب تا زمان تحویل به صف نمی‌رود.
پیوندهای نیازمند پیش‌نمایش رسانهٔ خارجی همچنان به Django می‌روند.
پیوندهای Markdown با متن دلخواه و عنوان اختیاری، از جمله نشانی‌های
نسبی به ریشهٔ سایت، پشتیبانی می‌شوند. اگر متن پیوند خالی باشد، نشانی
اعتبارسنجی‌شده نمایش داده می‌شود. مجوز پیوست همچنان جداگانه بررسی می‌شود.
در پیوند پاسخ به پیام کانال یا پیام مستقیم، نام فرستنده و گزیدهٔ پیام
هر کدام جهت متن مستقل دارند. نویسه‌های کدگذاری‌شده با عدد ده‌دهی و جداکنندهٔ
قدیمی نیز حفظ می‌شوند. پیوند پاسخ در سقف پیش‌نمایش‌های خودکار حساب می‌شود.
در زمان‌های درون متن مانند `<time:2024-03-01T01:15+03:30>`، متن اصلی
حفظ می‌شود و مقدار `datetime` بر حسب UTC است. تاریخ نامعتبر به صورت
متن نمایش داده می‌شود و قالب‌های پشتیبانی‌نشده به Django می‌روند.
در جدول‌های Markdown، تراز ستون‌ها و جداکنندهٔ داخل کد رعایت می‌شود.
در ردیف‌های کوتاه، خانه‌های باقی‌مانده خالی می‌مانند. پیوندهای ستون‌های اضافه در
خروجی و فهرست پیوست‌ها وارد نمی‌شوند. اگر حاصل‌ضرب تعداد ستون‌ها در
تعداد خط‌های جدول بیشتر از ۴۰۹۶ باشد، پردازش به Django واگذار می‌شود.
نقل‌قول تا ۱۶ سطح تودرتو پشتیبانی می‌شود. خط بعدی بدون نشانهٔ `>`
می‌تواند ادامهٔ نقل‌قول باشد. خط خالی بین دو نقل‌قول آن‌ها را جدا می‌کند.
پیوند سند داخل نقل‌قول می‌تواند پیوست ایجاد کند، مگر اینکه داخل کد باشد.
عمق بیشتر همچنان در Django پردازش می‌شود. منشن با نام، شناسه یا نام
و شناسهٔ منطبق پشتیبانی می‌شود. شناسهٔ منشن می‌تواند شامل رقم‌های ده‌دهی
یونیکد ۱۳ از جمله ترکیب رقم‌های فارسی و عربی و صفرهای ابتدایی باشد.
منشن داخل نقل‌قول و منشن کاربر غیرفعال بی‌صدا هستند. برای مهمان،
دسترسی به کاربران پیش از نمایش نام بررسی می‌شود.
در پیام مستقیم، منشن همگانی و منشن موضوع هم پشتیبانی می‌شوند. برای منشن
نامعتبر یا کاربر پنهان، فقط متن واردشده با تأکید معمول Markdown نمایش
داده می‌شود. نام مبهم همچنان به Django می‌رود. ارسال پیام مستقیم به گیرندهٔ
پنهان رد می‌شود. برای گروه‌های سفارشی و سیستمی،
مجوز منشن همهٔ گروه‌ها و عضویت در زیرگروه‌ها در یک پرس‌وجو بررسی می‌شود.
سقف ۱۶ نام گروه برداشته شده است. اگر چند گروه مجوز منشن ندهند، ترتیب
خطاها به ترتیب خواندن از پایگاه داده وابسته است و درخواست به Django می‌رود.
نام نمایشی گروه سیستمی
در متن ذخیره‌شده حتی برای درخواست فارسی انگلیسی است. منشن بی‌صدا و
منشن گروه غیرفعال به این مجوز نیاز ندارند. با تغییر گیرنده، مجوز منشن
در متن قبلی دوباره بررسی می‌شود.
برای منشن همگانی در کانال، تعداد مشترکان فعال و برای منشن موضوع، تعداد
افراد متمایزی که پیام داده‌اند یا واکنش ثبت کرده‌اند با احتساب فرستنده
محاسبه می‌شود. برای بیش از ۱۵ نفر، عضویت فرستنده در گروه مجاز سازمان
لازم است. اگر هر دو منشن حاضر باشند، مجوز کانال زودتر بررسی می‌شود.
هنگام زمان‌بندی، فقط مالک رویداد دریافت می‌کند.
پیوند کانال، موضوع و پیام به تطابق دقیق نام کانال و دسترسی فرستنده
به محتوا نیاز دارد. برای پیوند موضوع در کانال با تاریخچهٔ محدود، فقط
پیام‌های دریافتی خود فرستنده بررسی می‌شوند. شناسهٔ صریح پیام با همان
رقم‌های ورودی حفظ می‌شود. تاریخچهٔ همهٔ موضوع‌های قابل‌دسترسی پیام در یک
پرس‌وجو بررسی می‌شود. محدودیت‌های ۶۴ نام کانال و ۱۶ موضوع برداشته شده‌اند.
برای کانال ناشناخته یا خارج از دسترس فرستنده، نام و موضوع سادهٔ واردشده
مانند متن پررنگ نمایش داده می‌شود و شناسه یا نشانی کانال درج نمی‌شود.
همین رفتار برای موضوع غیرخالی در کانالی که فقط موضوع خالی می‌پذیرد
اعمال می‌شود.
در فهرست‌های شماره‌دار، عدد آغازین با رقم فارسی و صفرهای ابتدایی حفظ
می‌شود. فهرست نشانه‌دار می‌تواند ترکیبی از `*`، `+` و `-` باشد. فهرست‌های
تودرتوی هم‌نوع با نقل‌قول‌ها در مجموع تا ۱۶ سطح پشتیبانی می‌شوند. تغییر
نوع در فهرست داخلی و پاراگراف تورفتهٔ جداگانه پس از فهرست به Django می‌روند.
بلوک کد ساده با چهار فاصله یا یک تب آغاز می‌شود. در این بلوک، نشانه‌های
Markdown و ایموجی‌ها به صورت متن باقی می‌مانند و پیوند فایل پیوست
ایجاد نمی‌کند. در بلوک‌های محصور با بک‌تیک یا `~`، اگر زبان مشخص
نشده باشد، زبان پیش‌فرض سازمان ملاک است. Rust زبان خالی، `text`،
`txt` و `plain` را پشتیبانی می‌کند. بلوک‌های `quote` و `quoted` به
نقل‌قول جداگانه تبدیل می‌شوند. در بلوک `spoiler`، عنوان و متن جداگانه
پردازش می‌شوند و منشن‌ها همچنان نیاز به مجوز دارند. بلوک‌های محصور
تودرتو، زبان‌های دیگر و برجسته‌سازی نحو به Django می‌روند.
با تنظیم `ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE`، ایموجی‌های یونیکد
و نام‌های کوتاه هم در Rust رندر می‌شوند. برای تصویر سفارشی باید
`ZULIP_RUST_EMOJI_URL_BASE` هم تنظیم شود. ایموجی فعال سازمان بر نام
کوتاه استاندارد اولویت دارد و پس از غیرفعال‌سازی، نام استاندارد
دوباره استفاده می‌شود. درون کد، متن ایموجی دست‌نخورده باقی می‌ماند.
تبدیل ۱۲ شکلک متنی از تنظیم `translate_emoticons` فرستنده در زمان
ایجاد یا ویرایش پیروی می‌کند. شکلک تبدیل‌شده همیشه از ایموجی استاندارد
استفاده می‌کند، حتی اگر سازمان برای همان نام تصویر سفارشی داشته باشد.
با فعال کردن
[پشتیبانی کانال](README.md#schedule-channel-messages-through-rust-http)
می‌توان موضوع را ویرایش کرد و پیام را بین کانال و گفتگوی مستقیم جابه‌جا کرد.
در ویرایش، Rust ابتدا وجود تغییر و فیلدهای لازم برای تغییر نوع پیام
را بررسی می‌کند. پس از بررسی زمان، مالکیت و وضعیت پیام، شکل گیرنده
با نوع جدید یا نوع قبلی پیام سنجیده می‌شود. خطای شناسهٔ نامعتبر کاربر
یا نویسهٔ نامعتبر موضوع بر خطای متن خالی و بایت نال مقدم است. در صورت
وجود چند شناسهٔ نامعتبر، تا ۱۰۲۴ ورودی ترتیب مجموعهٔ Python رعایت می‌شود.
فهرست‌های بزرگ‌تر با چند شناسهٔ نامعتبر همچنان در Django بررسی می‌شوند.
Rust خطای فیلدهای الزامی، JSON نامعتبر، نوع نادرست مقدار، نوع ناشناختهٔ
پیام و ارسال هم‌زمان `topic` و `subject` را به ترتیب پارامترهای تابع Django
برمی‌گرداند. در ایجاد، بررسی `to` پیش از `type` و در ویرایش پس از نوع و
زمان ارسال انجام می‌شود. خطای پارامتر پس از احراز هویت و ثبت فعالیت
برگردانده می‌شود و تغییری در پیام و صف رویدادهای آن ایجاد نمی‌کند.
با تنظیم `ZULIP_RUST_CROSS_REALM_BOT_EMAILS` مطابق فهرست Django،
شناسهٔ گیرندهٔ سازمان دیگر فقط در صورت مجاز بودن نشانی تحویل ایمیل
پذیرفته می‌شود. در بررسی عضویت افراد گفتگو در یک سازمان، نشانی عمومی
ملاک تشخیص استثنای ربات است. بدون این تنظیم، بررسی گیرندهٔ بین‌سازمانی
به Django واگذار می‌شود.
برای فرستندهٔ انسانی، خطای کانال ناموجود، بایگانی‌شده یا خارج از
دسترس، جایگاه نویسهٔ نامعتبر موضوع و سیاست موضوع خالی در Rust
بررسی می‌شوند. در پیام مستقیم، ربات فرستنده و گفتگویی که جز فرستنده
کاربر انسانی دیگری ندارد از محدودیت‌های ارسال و آغاز گفتگو معاف‌اند.
در گفتگوی تازه، اگر سیاست ارسال یا آغاز گفتگو درخواست را رد کند،
در `POST` گروه، گیرنده و عضویت‌ها باقی می‌مانند و در `PATCH` تغییرات
تراکنش برمی‌گردند. در هر دو حالت پیام و رویداد جدیدی ایجاد نمی‌شود.
دسترسی مهمان به گیرندگان پیش از بررسی فعال بودن حساب و ایجاد گروه
سنجیده می‌شود. در نتیجه نشانی عمومی گیرندهٔ غیرفعال فقط در خطای
گیرندهٔ قابل‌مشاهده نمایش داده می‌شود. حساب‌های موقت آینه‌سازی
از بررسی فعال بودن مستثنا هستند. در صورت وجود چند گیرندهٔ غیرفعال
یا ناموجود، اولین خطا با ترتیب مجموعهٔ اعداد صحیح در CPython انتخاب
می‌شود. اگر تعداد بررسی‌های جدول هش از حد تعیین‌شده بگذرد، بررسی
درخواست به Django واگذار می‌شود. هنگام حفظ گیرندگان پیشین، ترتیب
صعودی شناسه‌ها ملاک است.
برای ربات عادی، عضویت و مجوزهای مالک ربات برای ارسال و ایجاد موضوع
هم بررسی می‌شوند. برای کانال ناموجود یا بدون عضو فعال، اگر از آخرین
هشدار به مالک ربات حداکثر یک دقیقه گذشته باشد، Rust درخواست را بدون
هشدار تکراری پردازش می‌کند. با تنظیم `ZULIP_RUST_SCHEDULED_BOT_ALERTS`،
هشدار تازه برای کانال ناموجود یا خالی به صورت پیام مستقیم در Rust ثبت
می‌شود. کش پیام، پاک‌سازی کش ربات، وضعیت خوانده‌شدن برای مالک در صورت
بی‌صدا کردن فرستنده و ترتیب رویدادهای صف با Django مقایسه شده‌اند.
هشدار هنگام رد درخواست ایجاد می‌تواند باقی بماند. ویرایش ناموفق پیام و
زمان هشدار را برمی‌گرداند و رویدادی منتشر نمی‌کند. نبود تنظیمات، واژهٔ
هشدار منطبق یا پیوند پشتیبانی‌نشده هنوز درخواست را به Django می‌فرستد.
Rust تا ۳۲ لینک‌ساز سفارشی با پیشوند ثابت شامل `#` یا `-`، شناسهٔ عددی
و نام اختیاری مخزن را به ترتیب تنظیمات سازمان اعمال می‌کند. نشانی مقصد
باید الگوی سادهٔ HTTPS با میزبان ثابت باشد. تغییر گیرنده به‌تنهایی
متن را دوباره اعتبارسنجی می‌کند ولی HTML ذخیره‌شده را تغییر نمی‌دهد.
اگر احتمال تطبیق لینک‌ساز پشتیبانی‌نشده با متن وجود داشته باشد یا درخواست
پشتیبانی نشود، nginx آن را با همان متد و بدنه به Django
می‌فرستد. در نتیجه `POST` و `PATCH` هنوز در شمار عملیات مستقل نیستند.
[شرایط فعال‌سازی و بازگشت](README.md#schedule-direct-messages-through-rust-http)

[پیاده‌سازی](src/http/scheduled_messages.rs)،
[تست مقایسه](../zerver/tests/test_scheduled_messages.py)،
[فعال‌سازی و بازگشت](README.md#delete-scheduled-messages-and-reminders-through-rust)

## قرارداد متن‌های ذخیره‌شده

`GET /api/v1/saved_snippets` با Basic Auth فقط متن‌های کاربر احرازشده
را از `zerver_savedsnippet` برمی‌گرداند. نتیجه شامل `id`، `title`،
`content` و `date_created` برحسب ثانیهٔ صحیح UTC است. ترتیب صریحی
در کوئری Django و Rust وجود ندارد. view خواندنی دادهٔ متن‌ها را تغییر
نمی‌دهد، کش متن‌ها را استفاده نمی‌کند و رویداد `saved_snippets` منتشر نمی‌کند.
در صورت پیکربندی Redis و RabbitMQ، ثبت فعالیت با نام `get_saved_snippets`
پیش از بررسی سهمیهٔ `api_by_user` انجام می‌شود. کلاینت `internal` با
IP واقعی `127.0.0.1` یا `::1` معاف است. تنظیم debug در Django و معادل
آن در Rust همین معافیت را برای IP غیرمحلی هم فعال می‌کند.
[view](../zerver/views/saved_snippets.py)، [مدل](../zerver/models/saved_snippets.py)،
[تست HTTP](../zerver/tests/test_saved_snippets.py)

`HEAD` همان هدرها و بدنهٔ خالی دارد. Rust این دو روش را مستقیم یا از
پروکسی توسعه و nginx آزمایشی سرو می‌کند.

`POST` در هر دو پیاده‌سازی عنوان و محتوای فرم را اعتبارسنجی می‌کند و
ردیف `zerver_savedsnippet` را همراه با `zerver_realmauditlog` و نوع
`SAVED_SNIPPET_CREATED` در یک تراکنش ثبت می‌کند. پاسخ شناسهٔ تازهٔ
`saved_snippet_id` را می‌دهد. رویداد `saved_snippets/add` پس از commit
فقط برای صاحب متن به صف `notify_tornado` فرستاده می‌شود. برش Rust برای
یک فرایند Tornado فعال شده است و تنظیمات نوشتن آن مستقل از خواندن است.
[تراکنش و رویداد Django](../zerver/actions/saved_snippets.py)، [راهنمای staging برای POST](README.md#enable-saved-snippet-creation)

`PATCH /api/v1/saved_snippets/{saved_snippet_id}` عنوان یا محتوا یا هر دو را
برای صاحب متن به‌روز می‌کند. تاریخ ایجاد و فیلدهای حذف‌شده از درخواست
حفظ می‌شوند. درخواست بدون عنوان و محتوا موفق است و تغییری در متن یا
رویداد ویرایش ایجاد نمی‌کند. با ورودی معتبر برای تغییر، متن ناموجود و
متن متعلق به کاربر دیگر هر دو `404` می‌گیرند. پس از commit در PostgreSQL،
رویداد `saved_snippets/update` با متن کامل فقط برای صاحب متن از Tornado
تحویل می‌شود. هدایت PATCH مستقل از GET و POST است.
[تست مقایسه](../zerver/tests/test_saved_snippets.py)، [راهنمای staging برای PATCH](README.md#enable-saved-snippet-editing)

`DELETE /api/v1/saved_snippets/{saved_snippet_id}` فقط ردیف صاحب متن را
حذف می‌کند و audit قبلی را نگه می‌دارد. پس از commit، رویداد
`saved_snippets/remove` شامل شناسهٔ متن فقط برای صاحب آن فرستاده می‌شود.
متن ناموجود یا متعلق به دیگری `404` می‌گیرد. هدایت DELETE در staging
با عوض کردن map مستقل از PATCH قابل برگشت است.
[راهنمای staging برای DELETE](README.md#enable-saved-snippet-deletion)

`GET /json/saved_snippets` و `HEAD` همان فهرست شخصی را با نشست Django
برمی‌گردانند. Rust از اعتبارسنج مشترک امضا، انقضا و هش نشست، رفتار CSRF
روش‌های امن، و سهمیهٔ وب قبل از ثبت فعالیت استفاده می‌کند. مسیریابی
خواندن وب مستقل از API است. Django مسیر `OPTIONS` را سرو می‌کند.
[راهنمای staging برای خواندن وب](README.md#enable-saved-snippet-web-reads)

`POST /json/saved_snippets` با نشست Django و اعتبارسنجی CSRF اجرا می‌شود.
بررسی CSRF پیش از سهمیه، ثبت فعالیت و نوشتن است و برای POST با
`method=GET` نیز انجام می‌شود. Rust از همان تراکنش ایجاد API برای ثبت متن
و audit استفاده می‌کند و بعد از commit رویداد `saved_snippets/add` را فقط
برای صاحب متن منتشر می‌کند. هدایت POST وب از خواندن وب و مسیر API مستقل
قابل برگشت است.
[راهنمای staging برای ایجاد متن در وب](README.md#enable-saved-snippet-web-creation)

`PATCH /json/saved_snippets/{saved_snippet_id}` با نشست Django و مقایسهٔ
کوکی CSRF با هدر `X-CSRFToken` اجرا می‌شود. بررسی نشست و CSRF پیش از سهمیه
و ثبت فعالیت است. ویرایش از همان عملیات PostgreSQL و اعلان API استفاده
می‌کند. کش متن‌ها در این عملیات تغییر نمی‌کند. هدایت PATCH وب مستقل
است و Django درخواست POST با override روش را سرو می‌کند.
[تست مقایسه](../zerver/tests/test_saved_snippets.py)،
[راهنمای staging برای ویرایش متن در وب](README.md#enable-saved-snippet-web-editing)

`DELETE /json/saved_snippets/{saved_snippet_id}` با همان نشست و بررسی
هدر CSRF اجرا می‌شود. منطق حذف API فقط ردیف صاحب متن را حذف می‌کند.
audit ایجاد حفظ می‌شود و رویداد `saved_snippets/remove` پس از commit فقط
برای صاحب متن منتشر می‌شود. کش متن‌ها در این عملیات تغییر نمی‌کند.
تغییر map در nginx می‌تواند فقط DELETE را به Django برگرداند.
[راهنمای staging برای حذف متن در وب](README.md#enable-saved-snippet-web-deletion)

## فهرست OpenAPI

«مستندات» در ستون مسیریابی به مدخل‌های نمونه اشاره می‌کند. «توسعه» یعنی مسیر
فقط در تنظیمات توسعه ثبت می‌شود. «push» یعنی مسیر با URLconf سرویس اعلان
ثبت می‌شود. «Rust اختیاری» یعنی آن عملیات با تنظیم پروکسی توسعه یا nginx آزمایشی به Rust می‌رود.

| روش      | مسیر                                                    | operationId                            | handler                                                                        | مسیریابی                                   |
| -------- | ------------------------------------------------------- | -------------------------------------- | ------------------------------------------------------------------------------ | ------------------------------------------ |
| `GET`    | `/api/v1/attachments`                                   | `get-attachments`                      | `zerver.views.attachments.list_by_user`                                        | Rust اختیاری                               |
| `DELETE` | `/api/v1/attachments/{attachment_id}`                   | `remove-attachment`                    | `zerver.views.attachments.remove`                                              | Rust بومی برای پیوست محلیِ بدون پیام      |
| `DELETE` | `/api/v1/bot_storage`                                   | `remove-bot-storage`                   | `zerver.views.storage.remove_storage`                                          | Rust اختیاری                               |
| `GET`    | `/api/v1/bot_storage`                                   | `get-bot-storage`                      | `zerver.views.storage.get_storage`                                             | Rust اختیاری                               |
| `PUT`    | `/api/v1/bot_storage`                                   | `update-bot-storage`                   | `zerver.views.storage.update_storage`                                          | Rust اختیاری                               |
| `GET`    | `/api/v1/bots/{bot_id}/api_key`                         | `get-bot-api-key`                      | `zerver.views.users.get_bot_api_key`                                           | Rust اختیاری                               |
| `POST`   | `/api/v1/bots/{bot_id}/api_key/regenerate`              | `regenerate-bot-api-key`               | `zerver.views.users.regenerate_bot_api_key`                                    | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/calls/bigbluebutton/create`                    | `create-big-blue-button-video-call`    | `zerver.views.video_calls.get_bigbluebutton_url`                               | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/calls/constructorgroups/create`                | `create-constructor-groups-video-call` | `zerver.views.video_calls.make_constructor_groups_video_call`                  | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/calls/google_meet/create`                      | `create-google-meet-video-call`        | `zerver.views.video_calls.make_google_meet_video_call`                         | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/calls/nextcloud_talk/create`                   | `create-nextcloud-talk-video-call`     | `zerver.views.video_calls.create_nextcloud_talk_url`                           | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/calls/webex/create`                            | `create-webex-video-call`              | `zerver.views.video_calls.make_webex_video_call`                               | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/channel_folders`                               | `get-channel-folders`                  | `zerver.views.channel_folders.get_channel_folders`                             | Rust اختیاری                               |
| `PATCH`  | `/api/v1/channel_folders`                               | `patch-channel-folders`                | `zerver.views.channel_folders.reorder_realm_channel_folders`                   | Rust اختیاری با واگذاری به Django          |
| `POST`   | `/api/v1/channel_folders/create`                        | `create-channel-folder`                | `zerver.views.channel_folders.create_channel_folder`                           | Rust اختیاری با واگذاری به Django          |
| `PATCH`  | `/api/v1/channel_folders/{channel_folder_id}`           | `update-channel-folder`                | `zerver.views.channel_folders.update_channel_folder`                           | Rust اختیاری با واگذاری به Django          |
| `POST`   | `/api/v1/channels/create`                               | `create-channel`                       | `zerver.views.streams.create_channel`                                          | Rust آزمایشی با واگذاری به Django          |
| `DELETE` | `/api/v1/default_streams`                               | `remove-default-stream`                | `zerver.views.streams.remove_default_stream`                                   | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/default_streams`                               | `add-default-stream`                   | `zerver.views.streams.add_default_stream`                                      | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/dev_fetch_api_key`                             | `dev-fetch-api-key`                    | `zerver.views.development.dev_login.api_dev_fetch_api_key`                     | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/dev_list_users`                                | `dev-list-users`                       | `zerver.views.development.dev_login.api_dev_list_users`                        | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/drafts`                                        | `get-drafts`                           | `zerver.views.drafts.fetch_drafts`                                             | Rust اختیاری                               |
| `POST`   | `/api/v1/drafts`                                        | `create-drafts`                        | `zerver.views.drafts.create_drafts`                                            | Rust اختیاری                               |
| `DELETE` | `/api/v1/drafts/{draft_id}`                             | `delete-draft`                         | `zerver.views.drafts.delete_draft`                                             | Rust اختیاری                               |
| `PATCH`  | `/api/v1/drafts/{draft_id}`                             | `edit-draft`                           | `zerver.views.drafts.edit_draft`                                               | Rust اختیاری                               |
| `DELETE` | `/api/v1/events`                                        | `delete-queue`                         | `zerver.tornado.views.cleanup_event_queue`                                     | Tornado through optional Rust listener     |
| `GET`    | `/api/v1/events`                                        | `get-events`                           | `zerver.tornado.views.get_events`                                              | Optional Rust listener with Tornado queues |
| `GET`    | `/api/v1/export/realm`                                  | `get-realm-exports`                    | `zerver.views.realm_export.get_realm_exports`                                  | Rust اختیاری برای ذخیرهٔ محلی              |
| `POST`   | `/api/v1/export/realm`                                  | `export-realm`                         | `zerver.views.realm_export.export_realm`                                       | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/export/realm/consents`                         | `get-realm-export-consents`            | `zerver.views.realm_export.get_users_export_consents`                          | Rust اختیاری                               |
| `DELETE` | `/api/v1/export/realm/{export_id}`                      | `delete-realm-export`                  | `zerver.views.realm_export.delete_realm_export`                                | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/fetch_api_key`                                 | `fetch-api-key`                        | `zerver.views.auth.api_fetch_api_key`                                          | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/get_stream_id`                                 | `get-stream-id`                        | `zerver.views.streams.json_get_stream_id`                                      | Rust اختیاری                               |
| `GET`    | `/api/v1/invites`                                       | `get-invites`                          | `zerver.views.invite.get_user_invites`                                         | Rust اختیاری                               |
| `POST`   | `/api/v1/invites`                                       | `send-invites`                         | `zerver.views.invite.invite_users_backend`                                     | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/invites/multiuse`                              | `create-invite-link`                   | `zerver.views.invite.generate_multiuse_invite_backend`                         | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/invites/multiuse/{invite_id}`                  | `revoke-invite-link`                   | `zerver.views.invite.revoke_multiuse_invite`                                   | Rust آزمایشی با واگذاری به Django          |
| `DELETE` | `/api/v1/invites/{invite_id}`                           | `revoke-email-invite`                  | `zerver.views.invite.revoke_user_invite`                                       | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/invites/{invite_id}/resend`                    | `resend-email-invite`                  | `zerver.views.invite.resend_user_invite_email`                                 | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/jwt/fetch_api_key`                             | `jwt-fetch-api-key`                    | `zerver.views.auth.jwt_fetch_api_key`                                          | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/mark_all_as_read`                              | `mark-all-as-read`                     | `zerver.views.message_flags.mark_all_as_read`                                  | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/mark_stream_as_read`                           | `mark-stream-as-read`                  | `zerver.views.message_flags.mark_stream_as_read`                               | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/mark_topic_as_read`                            | `mark-topic-as-read`                   | `zerver.views.message_flags.mark_topic_as_read`                                | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/messages`                                      | `get-messages`                         | `zerver.views.message_fetch.get_messages_backend`                              | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages`                                      | `send-message`                         | `zerver.views.message_send.send_message_backend`                               | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages/flags`                                | `update-message-flags`                 | `zerver.views.message_flags.update_message_flags`                              | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages/flags/narrow`                         | `update-message-flags-for-narrow`      | `zerver.views.message_flags.update_message_flags_for_narrow`                   | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/messages/matches_narrow`                       | `check-messages-match-narrow`          | `zerver.views.message_fetch.messages_in_narrow_backend`                        | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages/render`                               | `render-message`                       | `zerver.views.message_send.render_message_backend`                             | Rust اختیاری با واگذاری به Django          |
| `DELETE` | `/api/v1/messages/{message_id}`                         | `delete-message`                       | `zerver.views.message_edit.delete_message_backend`                             | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/messages/{message_id}`                         | `get-message`                          | `zerver.views.message_edit.json_fetch_raw_message`                             | Rust آزمایشی با واگذاری به Django          |
| `PATCH`  | `/api/v1/messages/{message_id}`                         | `update-message`                       | `zerver.views.message_edit.update_message_backend`                             | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/messages/{message_id}/history`                 | `get-message-history`                  | `zerver.views.message_edit.get_message_edit_history`                           | Rust اختیاری با واگذاری به Django          |
| `DELETE` | `/api/v1/messages/{message_id}/reactions`               | `remove-reaction`                      | `zerver.views.reactions.remove_reaction`                                       | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages/{message_id}/reactions`               | `add-reaction`                         | `zerver.views.reactions.add_reaction`                                          | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/messages/{message_id}/read_receipts`           | `get-read-receipts`                    | `zerver.views.read_receipts.read_receipts`                                     | Rust اختیاری                               |
| `POST`   | `/api/v1/messages/{message_id}/report`                  | `report-message`                       | `zerver.views.message_report.report_message_backend`                           | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/messages/{message_id}/typing`                  | `set-typing-status-for-message-edit`   | `zerver.views.typing.send_message_edit_notification_backend`                   | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/mobile_push/e2ee/test_notification`            | `e2ee-test-notify`                     | `zerver.views.push_notifications.send_e2ee_test_push_notification_api`         | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/mobile_push/register`                          | `register-push-device`                 | `zerver.views.push_notifications.register_push_device`                         | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/mobile_push/test_notification`                 | `test-notify`                          | `zerver.views.push_notifications.send_test_push_notification_api`              | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/navigation_views`                              | `get-navigation-views`                 | `zerver.views.navigation_views.get_navigation_views`                           | Rust اختیاری                               |
| `POST`   | `/api/v1/navigation_views`                              | `add-navigation-view`                  | `zerver.views.navigation_views.add_navigation_view`                            | Rust اختیاری                               |
| `DELETE` | `/api/v1/navigation_views/{fragment}`                   | `remove-navigation-view`               | `zerver.views.navigation_views.remove_navigation_view`                         | Rust اختیاری                               |
| `PATCH`  | `/api/v1/navigation_views/{fragment}`                   | `edit-navigation-view`                 | `zerver.views.navigation_views.update_navigation_view`                         | Rust اختیاری                               |
| `POST`   | `/real-time`                                            | —                                      | —                                                                              | مستندات                                    |
| `POST`   | `/api/v1/realm/deactivate`                              | `deactivate-realm`                     | `zerver.views.realm.deactivate_realm`                                          | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/realm/domains`                                 | `get-realm-domains`                    | `zerver.views.realm_domains.list_realm_domains`                                | Rust اختیاری                               |
| `POST`   | `/api/v1/realm/domains`                                 | `add-realm-domain`                     | `zerver.views.realm_domains.create_realm_domain`                               | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/realm/domains/{domain}`                        | `delete-realm-domain`                  | `zerver.views.realm_domains.delete_realm_domain`                               | Rust آزمایشی با واگذاری                    |
| `PATCH`  | `/api/v1/realm/domains/{domain}`                        | `patch-realm-domain`                   | `zerver.views.realm_domains.patch_realm_domain`                                | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/realm/emoji`                                   | `get-custom-emoji`                     | `zerver.views.realm_emoji.list_emoji`                                          | Rust اختیاری                               |
| `DELETE` | `/api/v1/realm/emoji/{emoji_name}`                      | `deactivate-custom-emoji`              | `zerver.views.realm_emoji.delete_emoji`                                        | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/realm/emoji/{emoji_name}`                      | `upload-custom-emoji`                  | `zerver.views.realm_emoji.upload_emoji`                                        | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/realm/filters`                                 | `add-linkifier`                        | `zerver.views.realm_linkifiers.create_linkifier`                               | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/realm/filters/{filter_id}`                     | `remove-linkifier`                     | `zerver.views.realm_linkifiers.delete_linkifier`                               | Rust اختیاری                               |
| `PATCH`  | `/api/v1/realm/filters/{filter_id}`                     | `update-linkifier`                     | `zerver.views.realm_linkifiers.update_linkifier`                               | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/realm/linkifiers`                              | `get-linkifiers`                       | `zerver.views.realm_linkifiers.list_linkifiers`                                | Rust اختیاری                               |
| `PATCH`  | `/api/v1/realm/linkifiers`                              | `reorder-linkifiers`                   | `zerver.views.realm_linkifiers.reorder_linkifiers`                             | Rust اختیاری                               |
| `POST`   | `/api/v1/realm/playgrounds`                             | `add-code-playground`                  | `zerver.views.realm_playgrounds.add_realm_playground`                          | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/realm/playgrounds/{playground_id}`             | `remove-code-playground`               | `zerver.views.realm_playgrounds.delete_realm_playground`                       | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/realm/presence`                                | `get-presence`                         | `zerver.views.presence.get_statuses_for_realm`                                 | Rust اختیاری                               |
| `GET`    | `/api/v1/realm/profile_fields`                          | `get-custom-profile-fields`            | `zerver.views.custom_profile_fields.list_realm_custom_profile_fields`          | Rust اختیاری                               |
| `PATCH`  | `/api/v1/realm/profile_fields`                          | `reorder-custom-profile-fields`        | `zerver.views.custom_profile_fields.reorder_realm_custom_profile_fields`       | Rust اختیاری با واگذاری به Django          |
| `POST`   | `/api/v1/realm/profile_fields`                          | `create-custom-profile-field`          | `zerver.views.custom_profile_fields.create_realm_custom_profile_field`         | Rust اختیاری با واگذاری به Django          |
| `DELETE` | `/api/v1/realm/profile_fields/{field_id}`               | `delete-custom-profile-field`          | `zerver.views.custom_profile_fields.delete_realm_custom_profile_field`         | Rust اختیاری با واگذاری به Django          |
| `PATCH`  | `/api/v1/realm/profile_fields/{field_id}`               | `update-custom-profile-field`          | `zerver.views.custom_profile_fields.update_realm_custom_profile_field`         | Rust اختیاری با واگذاری به Django          |
| `POST`   | `/api/v1/realm/test_welcome_bot_custom_message`         | `test-welcome-bot-custom-message`      | `zerver.views.welcome_bot_custom_message.send_test_welcome_bot_custom_message` | Rust آزمایشی با واگذاری به Django          |
| `PATCH`  | `/api/v1/realm/user_settings_defaults`                  | `update-realm-user-settings-defaults`  | `zerver.views.realm.update_realm_user_settings_defaults`                       | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/register`                                      | `register-queue`                       | `zerver.views.events_register.events_register_backend`                         | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/register_client_device`                        | `register-client-device`               | `zerver.views.devices.register_device`                                         | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/reminders`                                     | `get-reminders`                        | `zerver.views.scheduled_messages.fetch_reminders`                              | Rust اختیاری                               |
| `POST`   | `/api/v1/reminders`                                     | `create-message-reminder`              | `zerver.views.reminders.create_reminders_message_backend`                      | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/reminders/{reminder_id}`                       | `delete-reminder`                      | `zerver.views.reminders.delete_reminder`                                       | Rust اختیاری                               |
| `POST`   | `/api/v1/remotes/push/e2ee/register`                    | `register-remote-push-device`          | `zilencer.views.register_remote_push_device_for_e2ee_push_notification`        | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/remove_client_device`                          | `remove-client-device`                 | `zerver.views.devices.remove_device`                                           | Rust آزمایشی با واگذاری                    |
| `POST`   | `/rest-error-handling`                                  | `rest-error-handling`                  | —                                                                              | مستندات                                    |
| `GET`    | `/api/v1/saved_snippets`                                | `get-saved-snippets`                   | `zerver.views.saved_snippets.get_saved_snippets`                               | Rust اختیاری                               |
| `POST`   | `/api/v1/saved_snippets`                                | `create-saved-snippet`                 | `zerver.views.saved_snippets.create_saved_snippet`                             | Rust اختیاری                               |
| `DELETE` | `/api/v1/saved_snippets/{saved_snippet_id}`             | `delete-saved-snippet`                 | `zerver.views.saved_snippets.delete_saved_snippet`                             | Rust اختیاری                               |
| `PATCH`  | `/api/v1/saved_snippets/{saved_snippet_id}`             | `edit-saved-snippet`                   | `zerver.views.saved_snippets.edit_saved_snippet`                               | Rust اختیاری                               |
| `GET`    | `/api/v1/scheduled_messages`                            | `get-scheduled-messages`               | `zerver.views.scheduled_messages.fetch_scheduled_messages`                     | Rust اختیاری                               |
| `POST`   | `/api/v1/scheduled_messages`                            | `create-scheduled-message`             | `zerver.views.scheduled_messages.create_scheduled_message_backend`             | Rust آزمایشی برای پیام ساده                |
| `DELETE` | `/api/v1/scheduled_messages/{scheduled_message_id}`     | `delete-scheduled-message`             | `zerver.views.scheduled_messages.delete_scheduled_messages`                    | Rust اختیاری                               |
| `PATCH`  | `/api/v1/scheduled_messages/{scheduled_message_id}`     | `update-scheduled-message`             | `zerver.views.scheduled_messages.update_scheduled_message_backend`             | Rust آزمایشی برای زمان و پیام              |
| `GET`    | `/api/v1/server_settings`                               | `get-server-settings`                  | `zerver.views.auth.api_get_server_settings`                                    | Rust اختیاری                               |
| `PATCH`  | `/api/v1/settings`                                      | `update-settings`                      | `zerver.views.user_settings.json_change_settings`                              | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/streams`                                       | `get-streams`                          | `zerver.views.streams.get_streams_backend`                                     | Rust اختیاری                               |
| `DELETE` | `/api/v1/streams/{stream_id}`                           | `archive-stream`                       | `zerver.views.streams.deactivate_stream_backend`                               | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/streams/{stream_id}`                           | `get-stream-by-id`                     | `zerver.views.streams.get_stream_backend`                                      | Rust اختیاری                               |
| `PATCH`  | `/api/v1/streams/{stream_id}`                           | `update-stream`                        | `zerver.views.streams.update_stream_backend`                                   | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/streams/{stream_id}/delete_topic`              | `delete-topic`                         | `zerver.views.streams.delete_in_topic`                                         | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/streams/{stream_id}/email_address`             | `get-stream-email-address`             | `zerver.views.streams.get_stream_email_address`                                | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/streams/{stream_id}/icon`                      | `delete-channel-picture`               | `zerver.views.channel_icon.delete_channel_icon`                                | Rust بومی با ذخیرهٔ محلی                   |
| `GET`    | `/api/v1/streams/{stream_id}/icon`                      | `get-channel-picture`                  | `zerver.views.channel_icon.serve_channel_icon`                                 | Rust بومی با ذخیرهٔ محلی                   |
| `POST`   | `/api/v1/streams/{stream_id}/icon`                      | `upload-channel-picture`               | `zerver.views.channel_icon.upload_channel_icon`                                | Rust بومی برای PNG و JPEG با ذخیرهٔ محلی   |
| `GET`    | `/api/v1/streams/{stream_id}/members`                   | `get-subscribers`                      | `zerver.views.streams.get_subscribers_backend`                                 | Rust اختیاری                               |
| `GET`    | `/api/v1/thumbnail/status/{realm_id_str}/{filename}`    | `check-thumbnail-status`               | `zerver.views.thumbnail.check_thumbnail_status`                                | Rust بومی در پروفایل پیوست‌ها                |
| `POST`   | `/api/v1/typing`                                        | `set-typing-status`                    | `zerver.views.typing.send_notification_backend`                                | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/user_groups`                                   | `get-user-groups`                      | `zerver.views.user_groups.get_user_groups`                                     | Rust اختیاری                               |
| `POST`   | `/api/v1/user_groups/create`                            | `create-user-group`                    | `zerver.views.user_groups.add_user_group`                                      | Rust آزمایشی با واگذاری                    |
| `PATCH`  | `/api/v1/user_groups/{user_group_id}`                   | `update-user-group`                    | `zerver.views.user_groups.edit_user_group`                                     | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/user_groups/{user_group_id}/deactivate`        | `deactivate-user-group`                | `zerver.views.user_groups.deactivate_user_group`                               | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/user_groups/{user_group_id}/members`           | `get-user-group-members`               | `zerver.views.user_groups.get_user_group_members`                              | Rust اختیاری                               |
| `POST`   | `/api/v1/user_groups/{user_group_id}/members`           | `update-user-group-members`            | `zerver.views.user_groups.update_user_group_backend`                           | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/user_groups/{user_group_id}/members/{user_id}` | `get-is-user-group-member`             | `zerver.views.user_groups.get_is_user_group_member`                            | Rust اختیاری                               |
| `GET`    | `/api/v1/user_groups/{user_group_id}/subgroups`         | `get-user-group-subgroups`             | `zerver.views.user_groups.get_subgroups_of_user_group`                         | Rust اختیاری                               |
| `POST`   | `/api/v1/user_groups/{user_group_id}/subgroups`         | `update-user-group-subgroups`          | `zerver.views.user_groups.update_subgroups_of_user_group`                      | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/user_topics`                                   | `update-user-topic`                    | `zerver.views.user_topics.update_user_topic`                                   | Rust اختیاری                               |
| `POST`   | `/api/v1/user_uploads`                                  | `upload-file`                          | `zerver.views.upload.upload_file_backend`                                      | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/user_uploads/{realm_id_str}/{filename}`        | `get-file-temporary-url`               | `zerver.views.upload.serve_file_url_backend`                                   | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/users`                                         | `get-users`                            | `zerver.views.users.get_members_backend`                                       | Rust اختیاری                               |
| `POST`   | `/api/v1/users`                                         | `create-user`                          | `zerver.views.users.create_user_backend`                                       | Rust آزمایشی با واگذاری به Django          |
| `DELETE` | `/api/v1/users/me`                                      | `deactivate-own-user`                  | `zerver.views.users.deactivate_user_own_backend`                               | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/me`                                      | `get-own-user`                         | `zerver.views.users.get_profile_backend`                                       | Rust اختیاری                               |
| `DELETE` | `/api/v1/users/me/alert_words`                          | `remove-alert-words`                   | `zerver.views.alert_words.remove_alert_words`                                  | Rust اختیاری                               |
| `GET`    | `/api/v1/users/me/alert_words`                          | `get-alert-words`                      | `zerver.views.alert_words.list_alert_words`                                    | Rust اختیاری                               |
| `POST`   | `/api/v1/users/me/alert_words`                          | `add-alert-words`                      | `zerver.views.alert_words.add_alert_words`                                     | Rust اختیاری                               |
| `DELETE` | `/api/v1/users/me/android_gcm_reg_id`                   | `remove-fcm-token`                     | `zerver.views.push_notifications.remove_android_reg_id`                        | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/users/me/android_gcm_reg_id`                   | `add-fcm-token`                        | `zerver.views.push_notifications.add_android_reg_id`                           | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/users/me/api_key/regenerate`                   | `regenerate-api-key`                   | `zerver.views.user_settings.regenerate_api_key`                                | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/users/me/apns_device_token`                    | `remove-apns-token`                    | `zerver.views.push_notifications.remove_apns_device_token`                     | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/users/me/apns_device_token`                    | `add-apns-token`                       | `zerver.views.push_notifications.add_apns_device_token`                        | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/users/me/avatar`                               | `delete-avatar`                        | `zerver.views.user_settings.delete_avatar_backend`                             | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/users/me/avatar`                               | `upload-avatar`                        | `zerver.views.user_settings.set_avatar_backend`                                | Rust آزمایشی با واگذاری                    |
| `POST`   | `/api/v1/users/me/dm_conversations/pin`                 | `update-dm-conversation-pin`           | `zerver.views.direct_message_groups.update_dm_conversation_pin`                | Rust اختیاری                               |
| `DELETE` | `/api/v1/users/me/muted_users/{muted_user_id}`          | `unmute-user`                          | `zerver.views.muted_users.unmute_user`                                         | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/users/me/muted_users/{muted_user_id}`          | `mute-user`                            | `zerver.views.muted_users.mute_user`                                           | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/users/me/presence`                             | `update-presence`                      | `zerver.views.presence.update_active_status_backend`                           | Rust آزمایشی با واگذاری به Django          |
| `DELETE` | `/api/v1/users/me/profile_data`                         | `remove-profile-data`                  | `zerver.views.custom_profile_fields.remove_user_custom_profile_data`           | Rust آزمایشی با واگذاری به Django          |
| `PATCH`  | `/api/v1/users/me/profile_data`                         | `update-profile-data`                  | `zerver.views.custom_profile_fields.update_user_custom_profile_data`           | Rust آزمایشی با واگذاری به Django          |
| `POST`   | `/api/v1/users/me/status`                               | `update-status`                        | `zerver.views.presence.update_user_status_backend`                             | Rust آزمایشی با واگذاری                    |
| `DELETE` | `/api/v1/users/me/subscriptions`                        | `unsubscribe`                          | `zerver.views.streams.remove_subscriptions_backend`                            | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/me/subscriptions`                        | `get-subscriptions`                    | `zerver.views.streams.list_subscriptions_backend`                              | Rust اختیاری                               |
| `POST`   | `/api/v1/users/me/subscriptions`                        | `subscribe`                            | `zerver.views.streams.add_subscriptions_backend`                               | Rust آزمایشی با واگذاری                    |
| `PATCH`  | `/api/v1/users/me/subscriptions/muted_topics`           | `mute-topic`                           | `zerver.views.user_topics.update_muted_topic`                                  | Rust اختیاری                               |
| `POST`   | `/api/v1/users/me/subscriptions/properties`             | `update-subscription-settings`         | `zerver.views.streams.update_subscription_properties_backend`                  | Rust آزمایشی با واگذاری به Django          |
| `PATCH`  | `/api/v1/users/me/subscriptions/{stream_id}`            | `update-subscription-property`         | `zerver.views.streams.update_subscriptions_property`                           | Rust آزمایشی با واگذاری به Django          |
| `GET`    | `/api/v1/users/me/{stream_id}/topics`                   | `get-stream-topics`                    | `zerver.views.streams.get_topics_backend`                                      | Rust اختیاری                               |
| `GET`    | `/api/v1/users/{email}`                                 | `get-user-by-email`                    | `zerver.views.users.get_user_by_email`                                         | Rust اختیاری                               |
| `PATCH`  | `/api/v1/users/{email}`                                 | `update-user-by-email`                 | `zerver.views.users.update_user_by_email_api`                                  | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/{user_id_or_email}/presence`             | `get-user-presence`                    | `zerver.views.presence.get_presence_backend`                                   | Rust اختیاری                               |
| `DELETE` | `/api/v1/users/{user_id}`                               | `deactivate-user`                      | `zerver.views.users.deactivate_user_backend`                                   | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/{user_id}`                               | `get-user`                             | `zerver.views.users.get_member_backend`                                        | Rust اختیاری                               |
| `PATCH`  | `/api/v1/users/{user_id}`                               | `update-user`                          | `zerver.views.users.update_user_by_id_api`                                     | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/{user_id}/channels`                      | `get-user-channels`                    | `zerver.views.users.get_subscribed_channels_backend`                           | Rust اختیاری                               |
| `POST`   | `/api/v1/users/{user_id}/reactivate`                    | `reactivate-user`                      | `zerver.views.users.reactivate_user_backend`                                   | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/{user_id}/status`                        | `get-user-status`                      | `zerver.views.presence.get_status_backend`                                     | Rust اختیاری                               |
| `POST`   | `/api/v1/users/{user_id}/status`                        | `update-status-for-user`               | `zerver.views.presence.update_user_status_admin`                               | Rust آزمایشی با واگذاری                    |
| `GET`    | `/api/v1/users/{user_id}/subscriptions/{stream_id}`     | `get-subscription-status`              | `zerver.views.users.get_subscription_backend`                                  | Rust اختیاری                               |
| `POST`   | `/zulip-outgoing-webhook`                               | `zulip-outgoing-webhooks`              | —                                                                              | مستندات                                    |

## عملیات خارج از OpenAPI زیر `/api/v1/`

مسیرهای مستقیم و عملیات ثبت‌شده در URLconfهای Django و سرویس push. شرح view flagها در [REST dispatcher](../zerver/lib/rest.py) آمده است.

| روش      | مسیر                                               | handler                                                                               | مسیریابی                                       | view flags                   |
| -------- | -------------------------------------------------- | ------------------------------------------------------------------------------------- | ---------------------------------------------- | ---------------------------- |
| `GET`    | `/api/v1/bots`                                     | `zerver.views.users.get_bots_backend`                                                 | Rust اختیاری                                   | —                            |
| `POST`   | `/api/v1/bots`                                     | `zerver.views.users.add_bot_backend`                                                  | Rust آزمایشی برای Generic با واگذاری به Django | —                            |
| `DELETE` | `/api/v1/bots/{bot_id}`                            | `zerver.views.users.deactivate_bot_backend`                                           | Rust آزمایشی با واگذاری                        | —                            |
| `PATCH`  | `/api/v1/bots/{bot_id}`                            | `zerver.views.users.patch_bot_backend`                                                | Rust آزمایشی با واگذاری                        | —                            |
| `POST`   | `/api/v1/calls/zoom/create`                        | `zerver.views.video_calls.make_zoom_video_call`                                       | Rust آزمایشی با واگذاری به Django              | —                            |
| `POST`   | `/api/v1/default_stream_groups/create`             | `zerver.views.streams.create_default_stream_group`                                    | Rust آزمایشی با واگذاری به Django              | —                            |
| `DELETE` | `/api/v1/default_stream_groups/{group_id}`         | `zerver.views.streams.remove_default_stream_group`                                    | Rust آزمایشی با واگذاری به Django              | —                            |
| `PATCH`  | `/api/v1/default_stream_groups/{group_id}`         | `zerver.views.streams.update_default_stream_group_info`                               | Rust آزمایشی با واگذاری به Django              | —                            |
| `PATCH`  | `/api/v1/default_stream_groups/{group_id}/streams` | `zerver.views.streams.update_default_stream_group_streams`                            | Rust آزمایشی با واگذاری به Django              | —                            |
| `GET`    | `/api/v1/messages/summary`                         | `zerver.views.message_summary.get_messages_summary`                                   | Rust اختیاری با رندر و واگذاری به Django       | `intentionally_undocumented` |
| `PATCH`  | `/api/v1/realm`                                    | `zerver.views.realm.update_realm`                                                     | Rust آزمایشی با واگذاری                        | —                            |
| `DELETE` | `/api/v1/realm/icon`                               | `zerver.views.realm_icon.delete_icon_backend`                                         | Rust آزمایشی با واگذاری به Django              | —                            |
| `GET`    | `/api/v1/realm/icon`                               | `zerver.views.realm_icon.get_icon_backend`                                            | Rust اختیاری                                   | —                            |
| `POST`   | `/api/v1/realm/icon`                               | `zerver.views.realm_icon.upload_icon`                                                 | Rust آزمایشی با واگذاری به Django              | —                            |
| `DELETE` | `/api/v1/realm/logo`                               | `zerver.views.realm_logo.delete_logo_backend`                                         | Rust آزمایشی با واگذاری به Django              | —                            |
| `GET`    | `/api/v1/realm/logo`                               | `zerver.views.realm_logo.get_logo_backend`                                            | Rust اختیاری                                   | —                            |
| `POST`   | `/api/v1/realm/logo`                               | `zerver.views.realm_logo.upload_logo`                                                 | Rust آزمایشی با واگذاری به Django              | —                            |
| `GET`    | `/api/v1/realm/subdomain/{subdomain}`              | `zerver.views.realm.check_subdomain_available`                                        | Rust اختیاری برای میزبان مشخص                  | —                            |
| `POST`   | `/api/v1/remotes/push/e2ee/notify`                 | `zilencer.views.remote_server_send_e2ee_push_notification`                            | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/push/notify`                      | `zilencer.views.remote_server_notify_push`                                            | Django (push)                                  | `intentionally_undocumented` |
| `POST`   | `/api/v1/remotes/push/register`                    | `zilencer.views.register_remote_push_device`                                          | Django (push)                                  | `intentionally_undocumented` |
| `POST`   | `/api/v1/remotes/push/test_notification`           | `zilencer.views.remote_server_send_test_notification`                                 | Django (push)                                  | `intentionally_undocumented` |
| `POST`   | `/api/v1/remotes/push/unregister`                  | `zilencer.views.unregister_remote_push_device`                                        | Django (push)                                  | `intentionally_undocumented` |
| `POST`   | `/api/v1/remotes/push/unregister/all`              | `zilencer.views.unregister_all_remote_push_devices`                                   | Django (push)                                  | `intentionally_undocumented` |
| `POST`   | `/api/v1/remotes/server/analytics`                 | `zilencer.views.remote_server_post_analytics`                                         | Django (push)                                  | —                            |
| `GET`    | `/api/v1/remotes/server/analytics/status`          | `zilencer.views.remote_server_check_analytics`                                        | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/server/billing`                   | `corporate.views.remote_billing_page.remote_realm_billing_entry`                      | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/server/deactivate`                | `zilencer.views.deactivate_remote_server`                                             | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/server/register`                  | `zilencer.views.register_remote_server`                                               | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/server/register/transfer`         | `zilencer.views.transfer_remote_server_registration`                                  | Django (push)                                  | —                            |
| `POST`   | `/api/v1/remotes/server/register/verify_challenge` | `zilencer.views.verify_registration_transfer_challenge_ack_endpoint`                  | Django (push)                                  | —                            |
| `PATCH`  | `/api/v1/settings/display`                         | `zerver.views.user_settings.json_change_settings`                                     | Rust آزمایشی با واگذاری به Django              | `intentionally_undocumented` |
| `PATCH`  | `/api/v1/settings/notifications`                   | `zerver.views.user_settings.json_change_settings`                                     | Rust آزمایشی با واگذاری به Django              | `intentionally_undocumented` |
| `PATCH`  | `/api/v1/settings/web_display_preferences`         | `zerver.views.user_settings.update_web_display_preferences`                           | Rust آزمایشی با واگذاری به Django              | `intentionally_undocumented` |
| `PATCH`  | `/api/v1/settings/web_ui_version`                  | `zerver.views.user_settings.update_web_ui_version`                                    | Rust آزمایشی با واگذاری به Django              | `intentionally_undocumented` |
| `POST`   | `/api/v1/submessage`                               | `zerver.views.submessage.process_submessage`                                          | Rust آزمایشی با واگذاری به Django              | —                            |
| `POST`   | `/api/v1/users/me/onboarding_steps`                | `zerver.views.onboarding_steps.mark_onboarding_step_as_read`                          | Rust آزمایشی با واگذاری به Django              | `intentionally_undocumented` |
| `POST`   | `/api/v1/zcommand`                                 | `zerver.views.message_send.zcommand_backend`                                          | Rust آزمایشی با واگذاری به Django              | —                            |
| `POST`   | `/api/v1/zulip-services/verify/{access_token}/`    | `zerver.views.push_notifications.self_hosting_registration_transfer_challenge_verify` | Django                                         | —                            |

## مسیرهای وب زیر `/json/`

مسیرهای مشترک handler جدول‌های API را دارند. ستون مسیریابی، مسیرهای مخصوص وب را هم مشخص می‌کند.

| مسیر                                                  | روش‌ها                   | مسیریابی                                                                                                          |
| ----------------------------------------------------- | ------------------------ | ----------------------------------------------------------------------------------------------------------------- |
| `/json/antispam_challenge`                            | `GET`                    | Django با تولید چالش در Rust از طریق PyO3                                                                         |
| `/json/attachments`                                   | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/attachments/{attachment_id}`                   | `DELETE`                 | Rust بومی برای پیوست محلیِ بدون پیام                                                                               |
| `/json/bot_storage`                                   | `DELETE`, `GET`, `PUT`   | هر سه روش در Rust اختیاری                                                                                         |
| `/json/bots`                                          | `GET`, `POST`            | خواندن در Rust اختیاری. ساخت ربات از نوع Generic در Rust آزمایشی با واگذاری به Django                             |
| `/json/bots/{bot_id}`                                 | `DELETE`, `PATCH`        | PATCH: Rust آزمایشی با واگذاری؛ DELETE: Rust آزمایشی با واگذاری                                                   |
| `/json/bots/{bot_id}/api_key`                         | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/bots/{bot_id}/api_key/regenerate`              | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/calls/bigbluebutton/create`                    | `GET`                    | Rust آزمایشی با واگذاری                                                                                           |
| `/json/calls/constructorgroups/create`                | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/calls/google_meet/create`                      | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/calls/nextcloud_talk/create`                   | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/calls/webex/create`                            | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/calls/zoom/create`                             | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/channel_folders`                               | `GET`, `PATCH`           | `GET` در Rust اختیاری، نوشتن اختیاری با واگذاری به Django                                                         |
| `/json/channel_folders/create`                        | `POST`                   | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/channel_folders/{channel_folder_id}`           | `PATCH`                  | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/channels/create`                               | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/default_stream_groups/create`                  | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/default_stream_groups/{group_id}`              | `DELETE`, `PATCH`        | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/default_stream_groups/{group_id}/streams`      | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/default_streams`                               | `DELETE`, `POST`         | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/drafts`                                        | `GET`, `POST`            | Rust اختیاری برای هر روش                                                                                          |
| `/json/drafts/{draft_id}`                             | `DELETE`, `PATCH`        | Rust اختیاری برای هر روش                                                                                          |
| `/json/events`                                        | `DELETE`, `GET`          | Optional Rust listener with Tornado queues                                                                        |
| `/json/export/realm`                                  | `GET`, `POST`            | `GET` و `POST` در Rust اختیاری برای ذخیرهٔ محلی با واگذاری به Django                                              |
| `/json/export/realm/consents`                         | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/export/realm/{export_id}`                      | `DELETE`                 | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/fetch_api_key`                                 | `POST`                   | Rust آزمایشی برای نشست و گذرواژهٔ Argon2id با واگذاری به Django                                                   |
| `/json/get_stream_id`                                 | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/invites`                                       | `GET`, `POST`            | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/invites/multiuse`                              | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/invites/multiuse/{invite_id}`                  | `DELETE`                 | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/invites/{invite_id}`                           | `DELETE`                 | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/invites/{invite_id}/resend`                    | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/mark_all_as_read`                              | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/mark_stream_as_read`                           | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/mark_topic_as_read`                            | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages`                                      | `GET`, `POST`            | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/flags`                                | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/flags/narrow`                         | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/matches_narrow`                       | `GET`                    | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/render`                               | `POST`                   | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/messages/summary`                              | `GET`                    | Rust اختیاری با رندر و واگذاری به Django                                                                          |
| `/json/messages/{message_id}`                         | `DELETE`, `GET`, `PATCH` | `GET` Rust آزمایشی با واگذاری به Django، `PATCH` در Rust آزمایشی با واگذاری، `DELETE` در Rust آزمایشی با واگذاری  |
| `/json/messages/{message_id}/history`                 | `GET`                    | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/messages/{message_id}/reactions`               | `DELETE`, `POST`         | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/{message_id}/read_receipts`           | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/messages/{message_id}/report`                  | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/messages/{message_id}/typing`                  | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/mobile_push/e2ee/test_notification`            | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/mobile_push/register`                          | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/mobile_push/test_notification`                 | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/navigation_views`                              | `GET`, `POST`            | Rust اختیاری                                                                                                      |
| `/json/navigation_views/{fragment}`                   | `DELETE`, `PATCH`        | Rust اختیاری                                                                                                      |
| `/json/realm`                                         | `PATCH`                  | Rust آزمایشی با واگذاری                                                                                           |
| `/json/realm/deactivate`                              | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/realm/domains`                                 | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` در Rust آزمایشی با واگذاری                                                          |
| `/json/realm/domains/{domain}`                        | `DELETE`, `PATCH`        | Rust آزمایشی با واگذاری                                                                                           |
| `/json/realm/emoji`                                   | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/realm/emoji/{emoji_name}`                      | `DELETE`, `POST`         | DELETE و POST در Rust آزمایشی با واگذاری                                                                          |
| `/json/realm/filters`                                 | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/realm/filters/{filter_id}`                     | `DELETE`, `PATCH`        | Rust اختیاری، ویرایش با واگذاری                                                                                   |
| `/json/realm/icon`                                    | `DELETE`, `GET`, `POST`  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/realm/import/status/{confirmation_key}`        | `GET`                    | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/realm/linkifiers`                              | `GET`, `PATCH`           | Rust اختیاری                                                                                                      |
| `/json/realm/logo`                                    | `DELETE`, `GET`, `POST`  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/realm/playgrounds`                             | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/realm/playgrounds/{playground_id}`             | `DELETE`                 | Rust آزمایشی با واگذاری                                                                                           |
| `/json/realm/presence`                                | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/realm/profile_fields`                          | `GET`, `PATCH`, `POST`   | `GET` در Rust اختیاری، نوشتن اختیاری با واگذاری به Django                                                         |
| `/json/realm/profile_fields/{field_id}`               | `DELETE`, `PATCH`        | Rust اختیاری با واگذاری به Django                                                                                 |
| `/json/realm/subdomain/{subdomain}`                   | `GET`                    | Rust اختیاری در توسعه و staging برای میزبان مشخص                                                                  |
| `/json/realm/test_welcome_bot_custom_message`         | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/realm/user_settings_defaults`                  | `PATCH`                  | Rust آزمایشی با واگذاری                                                                                           |
| `/json/register`                                      | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/register_client_device`                        | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/reminders`                                     | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` در Rust آزمایشی با واگذاری                                                          |
| `/json/reminders/{reminder_id}`                       | `DELETE`                 | Rust اختیاری                                                                                                      |
| `/json/remove_client_device`                          | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/saved_snippets`                                | `GET`, `POST`            | Rust اختیاری                                                                                                      |
| `/json/saved_snippets/{saved_snippet_id}`             | `DELETE`, `PATCH`        | Rust اختیاری                                                                                                      |
| `/json/scheduled_messages`                            | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` آزمایشی برای پیام ساده                                                              |
| `/json/scheduled_messages/{scheduled_message_id}`     | `DELETE`, `PATCH`        | `DELETE` در Rust اختیاری، `PATCH` آزمایشی برای زمان، متن و مقصد                                                   |
| `/json/self-hosted-billing`                           | `GET`                    | Rust آزمایشی برای استقرار بدون سرویس اعلان واسط                                                                   |
| `/json/settings`                                      | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/settings/display`                              | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/settings/notifications`                        | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/settings/web_display_preferences`              | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/settings/web_ui_version`                       | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/streams`                                       | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/streams/{stream_id}`                           | `DELETE`, `GET`, `PATCH` | GET و DELETE و PATCH در Rust اختیاری با واگذاری به Django                                                         |
| `/json/streams/{stream_id}/delete_topic`              | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/streams/{stream_id}/email_address`             | `GET`                    | Rust آزمایشی با واگذاری                                                                                           |
| `/json/streams/{stream_id}/icon`                      | `DELETE`, `GET`, `POST`  | Rust بومی با ذخیرهٔ محلی و بارگذاری PNG و JPEG |
| `/json/streams/{stream_id}/members`                   | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/submessage`                                    | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/thumbnail/status/{realm_id_str}/{filename}`    | `GET`                    | Rust بومی در پروفایل پیوست‌ها                                                                                      |
| `/json/typing`                                        | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/user_groups`                                   | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/user_groups/create`                            | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/user_groups/{user_group_id}`                   | `PATCH`                  | Rust آزمایشی با واگذاری                                                                                           |
| `/json/user_groups/{user_group_id}/deactivate`        | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/user_groups/{user_group_id}/members`           | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` در Rust آزمایشی با واگذاری                                                          |
| `/json/user_groups/{user_group_id}/members/{user_id}` | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/user_groups/{user_group_id}/subgroups`         | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` در Rust آزمایشی با واگذاری                                                          |
| `/json/user_topics`                                   | `POST`                   | Rust اختیاری                                                                                                      |
| `/json/user_uploads`                                  | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/user_uploads/{realm_id_str}/{filename}`        | `GET`                    | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users`                                         | `GET`, `POST`            | GET: Rust اختیاری. POST: Rust آزمایشی با واگذاری به Django                                                        |
| `/json/users/me`                                      | `DELETE`, `GET`          | GET: Rust اختیاری؛ DELETE: Rust آزمایشی با واگذاری                                                                |
| `/json/users/me/alert_words`                          | `DELETE`, `GET`, `POST`  | Rust اختیاری                                                                                                      |
| `/json/users/me/android_gcm_reg_id`                   | `DELETE`, `POST`         | Rust آزمایشی با واگذاری                                                                                           |
| `/json/users/me/apns_device_token`                    | `DELETE`, `POST`         | Rust آزمایشی با واگذاری                                                                                           |
| `/json/users/me/avatar`                               | `DELETE`, `POST`         | DELETE و POST در Rust آزمایشی با واگذاری                                                                          |
| `/json/users/me/dm_conversations/pin`                 | `POST`                   | Rust اختیاری                                                                                                      |
| `/json/users/me/muted_users/{muted_user_id}`          | `DELETE`, `POST`         | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/onboarding_steps`                     | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/presence`                             | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/profile_data`                         | `DELETE`, `PATCH`        | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/status`                               | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/users/me/subscriptions`                        | `DELETE`, `GET`, `POST`  | `GET` در Rust اختیاری، `POST` و `DELETE` در Rust آزمایشی با واگذاری                                               |
| `/json/users/me/subscriptions/muted_topics`           | `PATCH`                  | Rust اختیاری                                                                                                      |
| `/json/users/me/subscriptions/properties`             | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/subscriptions/{stream_id}`            | `PATCH`                  | Rust آزمایشی با واگذاری به Django                                                                                 |
| `/json/users/me/{stream_id}/topics`                   | `GET`                    | Rust اختیاری با نشست. بازدید بدون نشست در Django                                                                  |
| `/json/users/{email}`                                 | `GET`, `PATCH`           | GET: Rust اختیاری؛ PATCH: Rust آزمایشی با واگذاری                                                                 |
| `/json/users/{user_id_or_email}/presence`             | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/users/{user_id}`                               | `DELETE`, `GET`, `PATCH` | GET: Rust اختیاری؛ PATCH: Rust آزمایشی با واگذاری؛ DELETE: Rust آزمایشی با واگذاری                                |
| `/json/users/{user_id}/channels`                      | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/users/{user_id}/reactivate`                    | `POST`                   | Rust آزمایشی با واگذاری                                                                                           |
| `/json/users/{user_id}/status`                        | `GET`, `POST`            | `GET` در Rust اختیاری، `POST` در Rust آزمایشی با واگذاری                                                          |
| `/json/users/{user_id}/subscriptions/{stream_id}`     | `GET`                    | Rust اختیاری                                                                                                      |
| `/json/zcommand`                                      | `POST`                   | Rust آزمایشی با واگذاری به Django                                                                                 |

## مسیرهای داخلی و مسیرهای ویژهٔ بدون پیشوند API

چهار مسیر ارتباط سرویس‌ها و مسیرهای سلامت، گزارش CSP و تحویل فایل از URLconfها استخراج شده‌اند. مسیرهای تحویل فایل با پرچم `override_api_url_scheme` از نشست و احراز هویت API پشتیبانی می‌کنند. [مسیریابی Django](../zproject/urls.py)، [مسیریابی Tornado](../zproject/tornado_urls.py)

| روش         | مسیر                                                                   | handler پایتون                                          | مسیریابی              |
| ----------- | ---------------------------------------------------------------------- | ------------------------------------------------------- | --------------------- |
| `POST`      | `/api/internal/notify_tornado`                                         | `zerver.tornado.views.notify`                           | Tornado               |
| `POST`      | `/api/internal/tusd`                                                   | `zerver.views.tusd.handle_tusd_hook`                    | Django                |
| `POST`      | `/api/internal/web_reload_clients`                                     | `zerver.tornado.views.web_reload_clients`               | Tornado               |
| `POST`      | `/api/v1/events/internal`                                              | `zerver.tornado.views.get_events_internal`              | Tornado               |
| `GET`       | `/avatar/{email}`                                                      | `zerver.views.users.avatar_by_email`                    | Django                |
| `GET`       | `/avatar/{email}/medium`                                               | `zerver.views.users.avatar_medium`                      | Django                |
| `GET`       | `/avatar/{user_id}`                                                    | `zerver.views.users.avatar_by_id`                       | Django                |
| `GET`       | `/avatar/{user_id}/medium`                                             | `zerver.views.users.avatar_medium`                      | Django                |
| `GET, HEAD` | `/compatibility`                                                       | `zerver.views.compatibility.check_global_compatibility` | Django / Rust (توسعه) |
| `GET`       | `/health`                                                              | `zerver.views.health.health`                            | Django                |
| `POST`      | `/report/csp_violations`                                               | `zerver.views.report.report_csp_violations`             | Django                |
| `GET`       | `/thumbnail`                                                           | `zerver.views.thumbnail.backend_serve_thumbnail`        | Django                |
| `GET`       | `/user_avatars/{path}`                                                 | `zerver.views.upload.serve_local_avatar_unauthed`       | Django                |
| `GET`       | `/user_uploads/download/{realm_id_str}/{filename}`                     | `zerver.views.upload.serve_file_download_backend`       | Django                |
| `GET`       | `/user_uploads/temporary/{token}/{filename}`                           | `zerver.views.upload.serve_file_unauthed_from_token`    | Django                |
| `GET`       | `/user_uploads/thumbnail/{realm_id_str}/{filename}/{thumbnail_format}` | `zerver.views.upload.serve_file_backend`                | Rust بومی برای نسخه‌های ذخیره‌شده |
| `GET`       | `/user_uploads/{realm_id_str}/{filename}`                              | `zerver.views.upload.serve_file_backend`                | Django                |

## Webhookهای ورودی

۹۶ مسیر ثبت‌شده برای ۹۲ اتصال، شامل چهار alias قدیمی. مسیرها در Django ثبت می‌شوند. `POST` روش ارسال رویداد است. Dropbox برای اعتبارسنجی آدرس، درخواست challenge غیر `POST` را نیز پردازش می‌کند. جدول بر اساس ثبت مسیر تهیه شده و همهٔ روش‌های پذیرفته‌شده به تفکیک handler ممیزی نشده‌اند. [ثبت اتصال‌ها](../zerver/lib/integrations.py)، [handler در Dropbox](../zerver/webhooks/dropbox/view.py)

| اتصال                 | مسیرها                                                                | handler                                                                    |
| --------------------- | --------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `airbrake`            | `/api/v1/external/airbrake`                                           | `zerver.webhooks.airbrake.view.api_airbrake_webhook`                       |
| `airbyte`             | `/api/v1/external/airbyte`                                            | `zerver.webhooks.airbyte.view.api_airbyte_webhook`                         |
| `alertmanager`        | `/api/v1/external/alertmanager`                                       | `zerver.webhooks.alertmanager.view.api_alertmanager_webhook`               |
| `ansibletower`        | `/api/v1/external/ansibletower`                                       | `zerver.webhooks.ansibletower.view.api_ansibletower_webhook`               |
| `appfollow`           | `/api/v1/external/appfollow`                                          | `zerver.webhooks.appfollow.view.api_appfollow_webhook`                     |
| `appveyor`            | `/api/v1/external/appveyor`                                           | `zerver.webhooks.appveyor.view.api_appveyor_webhook`                       |
| `azuredevops`         | `/api/v1/external/azuredevops`                                        | `zerver.webhooks.azuredevops.view.api_azuredevops_webhook`                 |
| `basecamp`            | `/api/v1/external/basecamp`                                           | `zerver.webhooks.basecamp.view.api_basecamp_webhook`                       |
| `beanstalk`           | `/api/v1/external/beanstalk`                                          | `zerver.webhooks.beanstalk.view.api_beanstalk_webhook`                     |
| `beeminder`           | `/api/v1/external/beeminder`                                          | `zerver.webhooks.beeminder.view.api_beeminder_webhook`                     |
| `bitbucket`           | `/api/v1/external/bitbucket`, `/api/v1/external/bitbucket2`           | `zerver.webhooks.bitbucket.view.api_bitbucket_webhook`                     |
| `bitbucketdatacenter` | `/api/v1/external/bitbucketdatacenter`, `/api/v1/external/bitbucket3` | `zerver.webhooks.bitbucketdatacenter.view.api_bitbucketdatacenter_webhook` |
| `buildbot`            | `/api/v1/external/buildbot`                                           | `zerver.webhooks.buildbot.view.api_buildbot_webhook`                       |
| `canarytoken`         | `/api/v1/external/canarytoken`                                        | `zerver.webhooks.canarytoken.view.api_canarytoken_webhook`                 |
| `circleci`            | `/api/v1/external/circleci`                                           | `zerver.webhooks.circleci.view.api_circleci_webhook`                       |
| `codeship`            | `/api/v1/external/codeship`                                           | `zerver.webhooks.codeship.view.api_codeship_webhook`                       |
| `crashlytics`         | `/api/v1/external/crashlytics`                                        | `zerver.webhooks.crashlytics.view.api_crashlytics_webhook`                 |
| `dbt`                 | `/api/v1/external/dbt`                                                | `zerver.webhooks.dbt.view.api_dbt_webhook`                                 |
| `delighted`           | `/api/v1/external/delighted`                                          | `zerver.webhooks.delighted.view.api_delighted_webhook`                     |
| `dialogflow`          | `/api/v1/external/dialogflow`                                         | `zerver.webhooks.dialogflow.view.api_dialogflow_webhook`                   |
| `dropbox`             | `/api/v1/external/dropbox`                                            | `zerver.webhooks.dropbox.view.api_dropbox_webhook`                         |
| `dropboxsign`         | `/api/v1/external/dropboxsign`, `/api/v1/external/hellosign`          | `zerver.webhooks.dropboxsign.view.api_dropboxsign_webhook`                 |
| `errbit`              | `/api/v1/external/errbit`                                             | `zerver.webhooks.errbit.view.api_errbit_webhook`                           |
| `flock`               | `/api/v1/external/flock`                                              | `zerver.webhooks.flock.view.api_flock_webhook`                             |
| `freshdesk`           | `/api/v1/external/freshdesk`                                          | `zerver.webhooks.freshdesk.view.api_freshdesk_webhook`                     |
| `freshping`           | `/api/v1/external/freshping`                                          | `zerver.webhooks.freshping.view.api_freshping_webhook`                     |
| `freshstatus`         | `/api/v1/external/freshstatus`                                        | `zerver.webhooks.freshstatus.view.api_freshstatus_webhook`                 |
| `front`               | `/api/v1/external/front`                                              | `zerver.webhooks.front.view.api_front_webhook`                             |
| `gitea`               | `/api/v1/external/gitea`                                              | `zerver.webhooks.gitea.view.api_gitea_webhook`                             |
| `github`              | `/api/v1/external/github`                                             | `zerver.webhooks.github.view.api_github_webhook`                           |
| `githubsponsors`      | `/api/v1/external/githubsponsors`                                     | `zerver.webhooks.github.view.api_github_webhook`                           |
| `gitlab`              | `/api/v1/external/gitlab`                                             | `zerver.webhooks.gitlab.view.api_gitlab_webhook`                           |
| `gocd`                | `/api/v1/external/gocd`                                               | `zerver.webhooks.gocd.view.api_gocd_webhook`                               |
| `gogs`                | `/api/v1/external/gogs`                                               | `zerver.webhooks.gogs.view.api_gogs_webhook`                               |
| `gong`                | `/api/v1/external/gong`                                               | `zerver.webhooks.gong.view.api_gong_webhook`                               |
| `gosquared`           | `/api/v1/external/gosquared`                                          | `zerver.webhooks.gosquared.view.api_gosquared_webhook`                     |
| `grafana`             | `/api/v1/external/grafana`                                            | `zerver.webhooks.grafana.view.api_grafana_webhook`                         |
| `greenhouse`          | `/api/v1/external/greenhouse`                                         | `zerver.webhooks.greenhouse.view.api_greenhouse_webhook`                   |
| `groove`              | `/api/v1/external/groove`                                             | `zerver.webhooks.groove.view.api_groove_webhook`                           |
| `harbor`              | `/api/v1/external/harbor`                                             | `zerver.webhooks.harbor.view.api_harbor_webhook`                           |
| `helloworld`          | `/api/v1/external/helloworld`                                         | `zerver.webhooks.helloworld.view.api_helloworld_webhook`                   |
| `heroku`              | `/api/v1/external/heroku`                                             | `zerver.webhooks.heroku.view.api_heroku_webhook`                           |
| `homeassistant`       | `/api/v1/external/homeassistant`                                      | `zerver.webhooks.homeassistant.view.api_homeassistant_webhook`             |
| `ifttt`               | `/api/v1/external/ifttt`                                              | `zerver.webhooks.ifttt.view.api_ifttt_webhook`                             |
| `intercom`            | `/api/v1/external/intercom`                                           | `zerver.webhooks.intercom.view.api_intercom_webhook`                       |
| `jira`                | `/api/v1/external/jira`                                               | `zerver.webhooks.jira.view.api_jira_webhook`                               |
| `jotform`             | `/api/v1/external/jotform`                                            | `zerver.webhooks.jotform.view.api_jotform_webhook`                         |
| `json`                | `/api/v1/external/json`                                               | `zerver.webhooks.json.view.api_json_webhook`                               |
| `librato`             | `/api/v1/external/librato`                                            | `zerver.webhooks.librato.view.api_librato_webhook`                         |
| `lidarr`              | `/api/v1/external/lidarr`                                             | `zerver.webhooks.lidarr.view.api_lidarr_webhook`                           |
| `linear`              | `/api/v1/external/linear`                                             | `zerver.webhooks.linear.view.api_linear_webhook`                           |
| `mention`             | `/api/v1/external/mention`                                            | `zerver.webhooks.mention.view.api_mention_webhook`                         |
| `netlify`             | `/api/v1/external/netlify`                                            | `zerver.webhooks.netlify.view.api_netlify_webhook`                         |
| `newrelic`            | `/api/v1/external/newrelic`                                           | `zerver.webhooks.newrelic.view.api_newrelic_webhook`                       |
| `notion`              | `/api/v1/external/notion`                                             | `zerver.webhooks.notion.view.api_notion_webhook`                           |
| `opencollective`      | `/api/v1/external/opencollective`                                     | `zerver.webhooks.opencollective.view.api_opencollective_webhook`           |
| `openproject`         | `/api/v1/external/openproject`                                        | `zerver.webhooks.openproject.view.api_openproject_webhook`                 |
| `opensearch`          | `/api/v1/external/opensearch`                                         | `zerver.webhooks.opensearch.view.api_opensearch_webhook`                   |
| `opsgenie`            | `/api/v1/external/opsgenie`                                           | `zerver.webhooks.opsgenie.view.api_opsgenie_webhook`                       |
| `pagerduty`           | `/api/v1/external/pagerduty`                                          | `zerver.webhooks.pagerduty.view.api_pagerduty_webhook`                     |
| `papertrail`          | `/api/v1/external/papertrail`                                         | `zerver.webhooks.papertrail.view.api_papertrail_webhook`                   |
| `patreon`             | `/api/v1/external/patreon`                                            | `zerver.webhooks.patreon.view.api_patreon_webhook`                         |
| `pingdom`             | `/api/v1/external/pingdom`                                            | `zerver.webhooks.pingdom.view.api_pingdom_webhook`                         |
| `radarr`              | `/api/v1/external/radarr`                                             | `zerver.webhooks.radarr.view.api_radarr_webhook`                           |
| `raygun`              | `/api/v1/external/raygun`                                             | `zerver.webhooks.raygun.view.api_raygun_webhook`                           |
| `redmine`             | `/api/v1/external/redmine`                                            | `zerver.webhooks.redmine.view.api_redmine_webhook`                         |
| `reviewboard`         | `/api/v1/external/reviewboard`                                        | `zerver.webhooks.reviewboard.view.api_reviewboard_webhook`                 |
| `rhodecode`           | `/api/v1/external/rhodecode`                                          | `zerver.webhooks.rhodecode.view.api_rhodecode_webhook`                     |
| `rundeck`             | `/api/v1/external/rundeck`                                            | `zerver.webhooks.rundeck.view.api_rundeck_webhook`                         |
| `semaphore`           | `/api/v1/external/semaphore`                                          | `zerver.webhooks.semaphore.view.api_semaphore_webhook`                     |
| `sentry`              | `/api/v1/external/sentry`                                             | `zerver.webhooks.sentry.view.api_sentry_webhook`                           |
| `shortcut`            | `/api/v1/external/shortcut`, `/api/v1/external/clubhouse`             | `zerver.webhooks.shortcut.view.api_shortcut_webhook`                       |
| `slack`               | `/api/v1/external/slack`                                              | `zerver.webhooks.slack.view.api_slack_webhook`                             |
| `slack_incoming`      | `/api/v1/external/slack_incoming`                                     | `zerver.webhooks.slack_incoming.view.api_slack_incoming_webhook`           |
| `sonarqube`           | `/api/v1/external/sonarqube`                                          | `zerver.webhooks.sonarqube.view.api_sonarqube_webhook`                     |
| `sonarr`              | `/api/v1/external/sonarr`                                             | `zerver.webhooks.sonarr.view.api_sonarr_webhook`                           |
| `splunk`              | `/api/v1/external/splunk`                                             | `zerver.webhooks.splunk.view.api_splunk_webhook`                           |
| `statuspage`          | `/api/v1/external/statuspage`                                         | `zerver.webhooks.statuspage.view.api_statuspage_webhook`                   |
| `stripe`              | `/api/v1/external/stripe`                                             | `zerver.webhooks.stripe.view.api_stripe_webhook`                           |
| `taiga`               | `/api/v1/external/taiga`                                              | `zerver.webhooks.taiga.view.api_taiga_webhook`                             |
| `teamcity`            | `/api/v1/external/teamcity`                                           | `zerver.webhooks.teamcity.view.api_teamcity_webhook`                       |
| `thinkst`             | `/api/v1/external/thinkst`                                            | `zerver.webhooks.thinkst.view.api_thinkst_webhook`                         |
| `transifex`           | `/api/v1/external/transifex`                                          | `zerver.webhooks.transifex.view.api_transifex_webhook`                     |
| `travis`              | `/api/v1/external/travis`                                             | `zerver.webhooks.travis.view.api_travis_webhook`                           |
| `trello`              | `/api/v1/external/trello`                                             | `zerver.webhooks.trello.view.api_trello_webhook`                           |
| `updown`              | `/api/v1/external/updown`                                             | `zerver.webhooks.updown.view.api_updown_webhook`                           |
| `uptimerobot`         | `/api/v1/external/uptimerobot`                                        | `zerver.webhooks.uptimerobot.view.api_uptimerobot_webhook`                 |
| `wekan`               | `/api/v1/external/wekan`                                              | `zerver.webhooks.wekan.view.api_wekan_webhook`                             |
| `wordpress`           | `/api/v1/external/wordpress`                                          | `zerver.webhooks.wordpress.view.api_wordpress_webhook`                     |
| `zabbix`              | `/api/v1/external/zabbix`                                             | `zerver.webhooks.zabbix.view.api_zabbix_webhook`                           |
| `zapier`              | `/api/v1/external/zapier`                                             | `zerver.webhooks.zapier.view.api_zapier_webhook`                           |
| `zendesk`             | `/api/v1/external/zendesk`                                            | `zerver.webhooks.zendesk.view.api_zendesk_webhook`                         |

## تکمیل parser بلوک Markdown: جداکننده و پاراگراف

`ZULIP_RUST_MARKDOWN_HORIZONTAL_RULES` تشخیص جداکننده و تقسیم بلوک‌های
اطراف را به Rust می‌سپارد. `ZULIP_RUST_MARKDOWN_PARAGRAPHS` تشخیص بلوک
خالی، حذف فاصلهٔ ابتدای پاراگراف و اتصال متن در فهرست فشرده را منتقل
می‌کند. هر دو مستقل و پیش‌فرض خاموش‌اند. ساخت Element، رندر inline،
metadata کامل، مجوز اعلان و orchestration ارسال همچنان در Django
هستند. این برش عملیات HTTP مستقلی اضافه نمی‌کند؛ شمار مسیرها همان
۲۸ از ۱۷۱ عملیات OpenAPI و ۲۸ از ۱۹۰ عملیات وب است.
[فعال‌سازی و بازگشت](README.md#parse-markdown-horizontal-rules-and-paragraphs-through-rust)

## تکمیل parser نقل‌قول و فهرست Markdown

`ZULIP_RUST_MARKDOWN_BLOCKQUOTES` مرز نقل‌قول و حذف نشان ابتدای خط را
به Rust می‌سپارد. پرچم `ZULIP_RUST_MARKDOWN_LIST_BLOCKS` تشخیص و تقسیم
آیتم‌های فهرست و شمارهٔ آغاز را منتقل می‌کند؛ با پیش‌پردازشگر
`ZULIP_RUST_MARKDOWN_LISTS` مستقل است. پرچم
`ZULIP_RUST_MARKDOWN_LIST_INDENT` سطح تورفتگی، انتخاب والد در مسیر
آخرین فرزند و حذف تورفتگی کامل دو فاصله‌ای را محاسبه می‌کند.
این پل‌ها مستقل و پیش‌فرض خاموش‌اند. ساخت و پیمایش درخت، رندر inline،
serialization و دادهٔ کامل رندر همچنان در Django هستند. شمار مسیرهای
مستقل همان ۲۸ از ۱۷۱ عملیات OpenAPI و ۲۸ از ۱۹۰ عملیات وب است؛
فایل Python حذف نشده است.
[فعال‌سازی و بازگشت](README.md#parse-markdown-blockquotes-and-lists-through-rust)

## تکمیل parser کد و سطرهای جدول Markdown

`ZULIP_RUST_MARKDOWN_INLINE_CODE` تشخیص backtick و backslash جفت‌شده،
محدودهٔ match برحسب کاراکتر Python و escaping متن کد را منتقل می‌کند.
`ZULIP_RUST_MARKDOWN_CODE_BLOCKS` حذف تورفتگی، تقسیم ادامهٔ متن، ادغام
کد مجاور و بازگرداندن خط خالی پس از کد را به Rust می‌سپارد.
`ZULIP_RUST_MARKDOWN_TABLES` تشخیص header و separator، وضعیت border
و تقسیم سلول با حفظ pipe و backtick escapeشده را محاسبه می‌کند.
هر سه مستقل و پیش‌فرض خاموش‌اند و surrogate را به Python می‌سپارند.
ساخت Element و جدول، alignment، پیمایش و serialization سند و دادهٔ
کامل رندر همچنان در Django هستند. مسیر email gateway همچنان parser
کد تورفته را ثبت نمی‌کند. شمار مسیرهای مستقل همان ۲۸ از ۱۷۱ عملیات
OpenAPI و ۲۸ از ۱۹۰ عملیات وب است؛ فایل Python حذف نشده است.
[کد inline](README.md#parse-markdown-inline-code-through-rust)،
[کد تورفته](README.md#plan-markdown-indented-code-blocks-through-rust) و
[سطر جدول](README.md#parse-markdown-tables-through-rust)

## قالب‌بندی متن و فیلدهای لینک داخلی

`ZULIP_RUST_MARKDOWN_EMPHASIS` تشخیص bold، italic و خط‌خورده را در
Rust انجام می‌دهد. `ZULIP_RUST_MARKDOWN_CHANNEL_SPANS` URL، attribute
و متن نمایشی لینک کانال، موضوع و پیام را می‌سازد. کنترل دیدپذیری،
سیاست موضوع و انتخاب لنگر همچنان در Django هستند. ساخت Element،
escaping، رندر تودرتو، serialization و metadata کامل رندر در Python
باقی‌اند. هر دو پرچم مستقل و پیش‌فرض خاموش‌اند و fallback قبلی حفظ
شده است. این برش عملیات HTTP مستقلی اضافه نکرده؛ شمار مسیرها همان
۲۸ از ۱۷۱ عملیات OpenAPI و ۲۸ از ۱۹۰ عملیات وب است و فایل Python
حذف نشده است.
[قالب‌بندی](README.md#parse-markdown-text-emphasis-through-rust)،
[فیلدهای لینک](README.md#build-markdown-channel-link-fields-through-rust)

## چیدمان جدول و اجرای فهرست Markdown

`ZULIP_RUST_MARKDOWN_TABLE_LAYOUT` تراز ستون‌ها، حذف فاصلهٔ ASCII
سلول‌ها و کوتاه یا بلندکردن ردیف تا عرض جدول را در Rust محاسبه می‌کند.
ردیف مصنوعی جدول بدون داده، attribute تراز ندارد؛ ردیف واقعی دارای
سلول خالی، تراز ستون را حفظ می‌کند. این پرچم از تشخیص و تقسیم سطر
با `ZULIP_RUST_MARKDOWN_TABLES` مستقل است.

`ZULIP_RUST_MARKDOWN_LIST_LAYOUT` انتخاب والد یا ادامهٔ فهرست قبلی،
اولین آیتم loose، عملیات آیتم تو‌در‌تو، شمارهٔ آغاز و تصمیم تبدیل
متن و tail قبلی به پاراگراف را به Rust می‌سپارد. شمارهٔ فارسی و صفر
ابتدایی، نوع متن atomic و ترتیب تغییر درخت و وضعیت parser حفظ می‌شوند.
این پرچم از parser بلوک، تورفتگی و پیش‌پردازش فهرست مستقل است؛
تنظیمات سفارشی پشتیبانی‌نشده و Unicode نامعتبر پیش از تغییر وضعیت
به runner پایتون واگذار می‌شوند.

`ZULIP_RUST_MARKDOWN_LIST_INDENT_LAYOUT` مقصد اجرای بلوک تورفته و
مقدار حذف تورفتگی را در Rust تعیین می‌کند. تصمیم ساخت پاراگراف برای
متن قبلی نیز در همان برنامه است؛ ساخت Element، نوع atomic متن و
ترتیب وضعیت `detabbed` هنگام موفقیت و خطای parser در Python حفظ
می‌شوند. این پرچم پیش‌فرض خاموش و از اجرای فهرست و helperهای
تورفتگی مستقل است. تنظیمات سفارشی، node غیررشته‌ای و Unicode
نامعتبر پیش از تغییر وضعیت به runner اصلی برمی‌گردند.
[تورفتگی](README.md#plan-markdown-list-indentation-through-rust)

هر سه پرچم پیش‌فرض خاموش‌اند. ساخت Element، رندر بازگشتی، stash و
placeholderهای inline، serialization و دادهٔ کامل رندر همچنان در
Python هستند. شمار مسیرهای مستقل همان ۲۸ از ۱۷۱ عملیات OpenAPI و
۲۸ از ۱۹۰ عملیات وب است؛ فایل Python حذف نشده است.
[جدول](README.md#plan-markdown-table-layout-through-rust)،
[فهرست](README.md#plan-markdown-list-execution-through-rust)

## اعمال الگو و پیمایش درخت inline

`ZULIP_RUST_MARKDOWN_INLINE_APPLY` کنترل اعمال الگوهای جدید و
`ZULIP_RUST_MARKDOWN_INLINE_TREE` پیمایش درخت inline را در Rust
اجرا می‌کنند. هر دو مستقل و پیش‌فرض خاموش‌اند. رفتار callback،
stash، اجداد، parent map، متن atomic و تغییرات پیش از خطا حفظ
می‌شود. regex، handler، Element و پردازش placeholder هنوز Python
هستند؛ AST بومی و renderer مستقل تکمیل نشده‌اند. شمار عملیات
مستقل همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب است.
[اعمال الگو](README.md#apply-markdown-inline-matches-through-rust)،
[پیمایش درخت](README.md#traverse-inline-markdown-trees-through-rust)

## موتور یکپارچهٔ inline

پرچم پیش‌فرض خاموش `ZULIP_RUST_MARKDOWN_INLINE_ENGINE` پیمایش،
pattern dispatch، اعمال match، بازسازی اجداد، ساخت placeholder و
بازکردن بازگشتی placeholderها را در یک runtime اجرا می‌کند.
فراخوانی داخلی متدهای اصلی مستقیم است؛ callbackهای سفارشی و
جایگزین‌شده همچنان زنده و Python هستند. خاموش‌کردن engine انتخاب
چهار پل مستقل قبلی inline را بازمی‌گرداند.

Element، رشته، regex، handlerها و جست‌وجوی placeholder هنوز Python
هستند؛ این برش AST بومی یا رندر مستقل محسوب نمی‌شود. پس از ۶۴
فراخوانی بومی تودرتو مسیر Python محدودیت recursion را اعمال می‌کند؛
عمق دقیق خطا و فریم‌های traceback برابر نیستند. تست profile حذف
فراخوانی wrapperهای اصلی را بررسی می‌کند؛ سنجش release در مستند
تحویل ثبت شده و پرچم پیش‌فرض خاموش می‌ماند.

تعداد عملیات مستقل تغییر نکرده است: ۲۸ از ۱۷۱ عملیات OpenAPI و
۲۸ از ۱۹۰ عملیات صریح وب. فایل Python حذف و مسیر پیش‌فرض استقرار
تغییر نکرده است. مالکیت بومی درخت و متن و metadata کامل رندر و
اعلان همچنان پیش‌نیاز نوشتن مستقل‌اند.

## هستهٔ inline قابل ساخت بدون Python

feature مستقل `native-markdown` همان برنامه‌ریز درخت، متن و stash
بومی را با API عمومی Rust در دسترس قرار می‌دهد. ساخت مستقل به
Python یا PyO3 وابسته نیست و featureهای HTTP و Python هر دو از
همین هسته استفاده می‌کنند. پنج تست یکپارچهٔ عمومی، قرارداد گراف و
stash و guard و واگذاری را بدون Django بررسی می‌کنند. ابزار مقایسهٔ
حالت کامل، پذیرش بومی و واگذاری را جداگانه گزارش می‌کند.
[ساخت مستقل](README.md#use-the-planner-from-rust)،
[مقایسهٔ حالت](README.md#compare-complete-native-and-python-state)

handlerهای باقی‌مانده، metadata، highlighting، TeX و preview هنوز
برای رندر مستقل لازم‌اند. این مرحله عملیات HTTP تازه‌ای را منتقل
نمی‌کند: شمار عملیات مستقل ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب است.
مسیر استقرار پیش‌فرض، پرچم‌های runtime و فایل‌های Python تغییر
نکرده‌اند.

## ایموجی نام‌دار در هستهٔ inline بومی

پرچم موجود `ZULIP_RUST_MARKDOWN_NATIVE_INLINE` اکنون نام‌های ASCII
ایموجی را نیز در همان runtime بومی پردازش می‌کند. Rust با کاتالوگ
جاری و ایموجی‌های فعال سازمان، گره‌های `span` و `img` و ویژگی‌های
مرتب آن‌ها را می‌سازد. اولویت نام سفارشی، نام ناشناخته، متن atomic
و stash حفظ می‌شوند. نام غیر ASCII و callback یا پیکربندی سفارشی
پیش از تغییر درخت به مسیر مرجع واگذار می‌شود.

API عمومی `native-markdown` کاتالوگ `NamedEmoji` و ویژگی‌های گره را
بدون وابستگی Python در اختیار renderer مستقل آینده می‌گذارد؛ مسیر
Django هنوز snapshot و اعتبارسنجی و serialization را انجام می‌دهد.
این مرحله عملیات HTTP جدیدی را منتقل و پرچم پیش‌فرضی را فعال نمی‌کند.
شمار عملیات مستقل همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب است.
[روش اجرا و حدود پشتیبانی](README.md#run-the-native-inline-markdown-planner)

## شکلک متنی در هستهٔ inline بومی

handler شمارهٔ ۹ و کاتالوگ `Emoticons` تشخیص مرز ASCII، ترتیب
جایگزینی، تنظیم جاری فرستنده و ساخت گرهٔ Unicode را در Rust انجام
می‌دهند. محتویات code و وضعیت کامل stash و درخت حفظ می‌شوند؛
پیکربندی ناسازگار یا helper سفارشی پیش از mutation واگذار می‌شود.
همان پرچم `ZULIP_RUST_MARKDOWN_NATIVE_INLINE` پیش‌فرض خاموش است.
این مرحله عملیات HTTP تازه‌ای را مستقل نمی‌کند؛ شمار همان ۲۸ از
۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار فایل‌های Python حذف‌شده صفر است.
[قرارداد اجرا](README.md#run-the-native-inline-markdown-planner)

## ایموجی Unicode در هستهٔ inline بومی

handler شمارهٔ ۱۰ و `UnicodeEmoji`، grammar، qualification، کاتالوگ
نام و ساخت span را در Rust اجرا می‌کنند. propertyهای صریح renderer
با ابزار محلی از `regex 2026.9.29` تولید می‌شوند؛ نسخه یا helper و
regex ناسازگار پیش از mutation واگذار می‌شود. پرچم native همچنان
پیش‌فرض خاموش است؛ بهبود سرعتی اثبات نشده است. مقایسهٔ نهایی تمام
Unicode scalarها و ۱۴٬۳۹۷ حالت کامل، بدون اختلاف بود.

این مرحله عملیات HTTP تازه‌ای را مستقل نمی‌کند: شمار همان ۲۸ از
۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار فایل‌های Python حذف‌شده صفر است.
لینک، mention و metadata کامل و اتصال renderer به listener هنوز
باقی‌اند. [قرارداد و بازتولید](README.md#run-the-native-inline-markdown-planner)

## parser مستقل لینک، تصویر و صوت

ماژول `markdown_link_syntax` با feature موجود `native-markdown`،
بازهٔ UTF-8 برچسب، مقصد، عنوان و پایان لینک و syntax مشترک تصویر
و صوت را بدون Python مشخص می‌کند. قواعد nested bracket و quote
مرجع حفظ می‌شوند؛ پایان منفی parser مرجع خطای صریح نیازمند
واگذاری است. ده تست عمومی Rust و ۳۵۰٬۰۴۶ مقایسهٔ syntax با
Python-Markdown 3.10.3 بدون اختلاف گذشتند.

این API آماده‌سازی است؛ dispatch زنده، بازکردن placeholder، بررسی
امنیت URL، بازنویسی محلی، انتخاب رسانه و metadata هنوز در مسیر
مرجع‌اند. پرچم تازه، تغییر پیش‌فرض و عملیات HTTP تازه‌ای ندارد.
شمار مستقل همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار فایل‌های
Python حذف‌شده صفر است.
[قرارداد و بازتولید](README.md#parse-inline-link-and-image-syntax-from-rust)

## آماده‌سازی متن مقصد و عنوان لینک

APIهای عمومی `markdown_link_syntax::unescape` و `prepare_text` با
feature موجود `native-markdown` جایگزینی یک‌مرحله‌ای stash و ترتیب
strip، dequote و فاصله‌های Python را بدون Python اجرا می‌کنند.
snapshot متنی عنصرها قرارداد ورودی است؛ استخراج آن از arena و
اتصال handler زنده، sanitizer، بازنویسی محلی و metadata باقی‌اند.
مقصد خروجی همچنان نامطمئن است و نباید مستقیم رندر شود.

هفت تست تازه و ۱٬۲۵۷٬۱۳۸ مقایسهٔ متن لینک و تصویر/صوت با
Python-Markdown 3.10.3 بدون اختلاف گذشتند. این API آماده‌سازی،
عملیات HTTP تازه یا حذف Python نیست؛ شمار همان ۲۸ از ۱۷۱ OpenAPI
و ۲۸ از ۱۹۰ وب و شمار فایل‌های Python حذف‌شده صفر است.
[قرارداد و بازتولید](README.md#parse-inline-link-and-image-syntax-from-rust)

## snapshot متن stash از arena بومی

API عمومی `markdown_native_inline::snapshot_text_stash` متن عنصرهای
stash را با ترتیب `ElementTree.itertext()`، tail فرزندان و بدون tail
ریشه، مستقیماً از arena می‌سازد. عنصر مشترک در هر محل حضور شمرده
می‌شود و متن atomic و placeholder تودرتو بدون تفسیر باقی می‌مانند.
چرخه، اندیس نامعتبر و سقف کار یا متن به واگذاری کل plan نیاز دارند.

هشت تست جدید و ۱۰۰٬۰۰۵ مقایسه با ElementTree روی میزبان بدون
اختلاف گذشتند. این API آماده‌سازی به dispatch زنده متصل نشده است؛
handler لینک، sanitizer، بازنویسی، رسانه و metadata هنوز باقی‌اند.
شمار همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب است و فایل Python
حذف نشده است.
[قرارداد و بازتولید](README.md#snapshot-native-inline-stash-text)

## لینک صریح در planner بومی

پرچم موجود و پیش‌فرض خاموش `ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1`
روی CPython 3.12 اکنون لینک صریح را از parser و snapshot متن stash
تا sanitizer، سیاست file، بازنویسی محلی و متن atomic در Rust اجرا
می‌کند. لینک پاسخ و فرزندان sender/excerpt نیز بومی هستند.
authority غیر ASCII یا براکت‌دار، helper و regex سفارشی یا سقف
اسکن ۸ MiB، کل plan را پیش از تغییر درخت میزبان واگذار می‌کند.
سیاست‌های جاری هر بار خوانده می‌شوند؛ ElementTree همچنان خروجی
را escape و serialize می‌کند. رسانه، مجوز پیوست و metadata اعلان
هنوز منتقل نشده‌اند و renderer مستقل کامل وجود ندارد.

مقایسهٔ مستقل sanitizer و لینک روی باینری نهایی Cargo، ۱٬۲۳۲٬۹۵۲
حالت را بدون اختلاف گذراند. گزارش پذیرش native و واگذاری را جدا
ثبت می‌کند؛ این شمار به معنی پذیرش بومی همهٔ حالت‌ها نیست.
عملیات مستقل همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار فایل
Python حذف‌شده صفر است. مسیر HTTP یا پیش‌فرض تازه‌ای فعال نشد.
[قرارداد و بازتولید](README.md#render-supported-explicit-links-natively)

## آماده‌سازی تصویر و اثر پیوست بدون Python

API عمومی `markdown_media::prepare_image` با feature موجود
`native-markdown`، parser مشترک، restore متن، sanitizer، بازنویسی
محلی و lookup preview مجاز را به attributeهای مرتب spinner و اثر
معوق ثبت پیوست تبدیل می‌کند. رد نمایش می‌تواند اثر پیوست داشته
باشد؛ واگذاری باید کل plan را پیش از mutation کنار بگذارد.
`markdown_media::attachment_path` قرارداد URL joining مرجع، مسیر
Unicode، بخش نقطه و خالی و پارامتر semicolon را حفظ می‌کند. کلید
خام preview با مسیر نرمال‌شدهٔ پیوست متفاوت است.

هفت تست عمومی و ۱٬۴۲۲٬۰۳۲ مقایسهٔ نهایی بدون اختلاف گذشتند؛ گزارش
پذیرش و واگذاری را جدا ثبت می‌کند. API مستقل هنوز به dispatch زنده
وصل نیست. صوت، guard helperها و commit اتمی metadata و درخت باقی‌اند.
renderer مستقل کامل، پرچم یا مسیر HTTP تازه ایجاد نشد؛ شمار عملیات
همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و فایل Python حذف‌شده صفر است.
[قرارداد و بازتولید](README.md#prepare-uploaded-images-and-attachment-effects-natively)

## API مستقل syntax و فیلدهای mention — ۲۰۲۶-۱۱-۲۰

`2f33d44209` scanner مشترک mention را با offset بایتی برای caller
بومی در دسترس می‌گذارد. `d93e4e0dec` آماده‌سازی `name|id`، span و
اثر اعلان را بدون وابستگی Python فراهم می‌کند. lookup مجاز، قواعد
lowercase و نام نمایشی گروه همچنان از snapshot میزبان تأمین می‌شوند.
سقف تبدیل عدد و رقم‌های decimal از همان runtime گرفته می‌شوند.

مقایسهٔ scanner روی ۴٬۶۶۷٬۳۳۸ حالت بدون اختلاف بود؛ fingerprint مرجع
Python 3.12 و 3.15 برابر است. مقایسهٔ فیلدها روی ۱۰۱٬۲۱۴ حالت در
Python 3.12 و ۱۰۱٬۳۰۴ حالت در میزبان نیز بدون اختلاف گذشت. snapshot
نهایی native شامل ۱۲۴ تست موفق است. این‌ها APIهای آماده‌سازی‌اند؛
اتصال به planner، guardها و commit اتمی metadata اعلان هنوز باقی‌اند.
موتور کامل Markdown یا تحویل اعلان مستقل Rust تأیید نشده است.

پرچم، پیش‌فرض یا مسیر HTTP تازه‌ای فعال نشد؛ شمار عملیات مستقل
همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و فایل Python حذف‌شده صفر است.
[قرارداد و بازتولید](README.md#prepare-mention-syntax-and-notification-fields-natively)

## صوت بومی و برنامه‌ریزی رسانه با metadata معوق

`markdown_media::prepare_audio` انتخاب MIME و preview مجاز، عنوان
خام، sanitizer و بازنویسی، استثناهای static و سازمان و URLهای
Camo را بدون Python آماده می‌کند. snapshot غایب و خالی متفاوت‌اند؛
رد صوت می‌تواند اثر پیوست داشته باشد و عنوان صریح لینک پیش از
این اثر رد می‌شود. جدول MIME از تنظیمات زندهٔ CPython 3.12 POSIX
می‌آید؛ وابستگی تازه‌ای اضافه نشد.

`markdown_native_inline::run_with_media` انتخاب صوت و تصویر را با
ترتیب registry در arena اجرا می‌کند. اثرهای پیوست و has_image تا
موفقیت کل plan نگه داشته می‌شوند؛ ترتیب و تکرار ناشی از اسکن مجدد
حفظ می‌شوند و خطا یا سقف منابع کل plan را واگذار می‌کند.

مقایسهٔ صوت، ۱٬۵۶۷٬۲۲۴ حالت، و مقایسهٔ planner، ۶۰۰٬۲۵۲ حالت،
بدون اختلاف داشتند؛ پذیرش و واگذاری در گزارش‌ها جدا هستند. Cargo
نهایی همهٔ featureها ۲۰۱ تست موفق و یک integration قدیمی ignored
داشت. این APIها هنوز به dispatch زنده و bridge وصل نشده‌اند و
renderer کامل مستقل نیستند. guard helperها و snapshot مجاز و
commit اتمی درخت و metadata در adapter قدم بعدی است. مسیر HTTP و
پیش‌فرض تازه‌ای فعال نشد؛ شمار عملیات همان ۲۸ از ۱۷۱ OpenAPI و
۲۸ از ۱۹۰ وب است و فایل Python حذف‌شده صفر باقی ماند.
[قرارداد صوت](README.md#prepare-audio-and-camo-attributes-natively) و
[planner رسانه](README.md#plan-native-media-with-pending-metadata)

## arena بومی mention و اثرهای معوق اعلان

`7e57b05e4c`، آماده‌سازی mentionهای کاربر، گروه و wildcard را در
planner مستقل با kindهای ۱۷ و ۱۸ اجرا می‌کند. دادهٔ مجاز، نام‌های
خام و نتیجهٔ lookup میزبان، نام نمایشی محلی‌شده و سیاست decimal
زنده از snapshot می‌آیند. lookup ناموفقِ صریح با کلید غایب فرق دارد؛
کلید غایب کل plan را واگذار می‌کند تا syntax ساخته‌شده در handler
قبلی، بدون lookup معتبر رد نشود.

مجموعه‌های اعلان و دو پرچم wildcard تا موفقیت کل arena معوق‌اند.
caller باید آن‌ها را با حفظ metadata قبلی و همراه درخت و همهٔ
اثرهای دیگر commit کند. شکست guard، محدودیت تبدیل عدد یا بودجهٔ
منابع، درخت و اثرها را با هم واگذار می‌کند. هشت تست عمومی جدید و
مقایسهٔ ۳۷۵٬۹۳۶ حالت با موتور واقعی inline در میزبان بدون اختلاف
گذشتند؛ mutant حذف اعلان، ۹۰۰ اختلاف داشت. Cargo مستقل میزبان
۱۶۱ تست native و ۴۰ تست بدون feature داشت. این API به adapter
زنده یا PyO3 متصل نشده و renderer کامل مستقل نیست.

شمار عملیات مستقل همان ۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار
فایل Python حذف‌شده صفر است. هیچ پیش‌فرض تازه‌ای فعال نشد.
[قرارداد و بازتولید](README.md#plan-native-mentions-with-pending-notification-effects)

## رندر بومی لینک کانال، موضوع و پیام

سه کامیت `229caf1aa3`، `139ecfb46e` و `d4803663b5` به‌ترتیب syntax و
فیلد مستقل، برنامه‌ریزی arena و اتصال guarded به پل Django را اضافه
می‌کنند. همان پرچم `ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` استفاده می‌شود
و پیش‌فرض همچنان خاموش است. snapshot فقط از نام‌های مجاز، سیاست cache
کانال و anchor موضوع خوانده می‌شود؛ realm با فیلد deferred یا helper
سفارشی بدون lookup تازه و پیش از mutation به Python واگذار می‌شود.

تقدم registry، شناسهٔ رشته‌ای پیام با رقم Unicode و صفر ابتدایی، موضوع
خالی، متن atomic، metadata قبلی و کنارگذاشتن کل plan در خطا حفظ شده‌اند.
این پیشرفت داخل renderer و پل PyO3 است؛ شمار عملیات مستقل همچنان ۲۸ از
۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب و شمار فایل‌های Python حذف‌شده صفر است.
[تأیید، محدودیت‌ها و ادامهٔ کار](MIGRATION_HANDOFF.md#لینکهای-کانال-موضوع-و-پیام-در-planner-بومی--۲۰۲۶-۱۱-۲۰)

## رندر زندهٔ mention و commit اعلان — ۲۰۲۶-۱۱-۲۰

`17ca756f56` با همان پرچم پیش‌فرض خاموش
`ZULIP_RUST_MARKDOWN_NATIVE_INLINE`، mention کاربر، گروه و wildcard
را از snapshot مجاز به planner و پل PyO3 متصل می‌کند. lookupهای
خام و ناموفق، lowercase میزبان، ترجمهٔ گروه سیستمی و حد عدد زنده
حفظ می‌شوند؛ کوئری تازه یا تغییر مجوز وجود ندارد. فیلد deferred،
نوع غیرمعمول، surrogate، snapshot ناقص و سقف منابع، کل plan را
پیش از mutation واگذار می‌کنند. `@` عادی به snapshot نیاز ندارد.

اثرهای اعلان تنها پس از موفقیت کل گراف، به setهای قبلی افزوده و
پرچم‌های wildcard با مقدار قبلی OR می‌شوند. شکست دیرهنگام همهٔ
درخت، registry، processor و rendering metadata را حفظ می‌کند.
منبع و خروجی snapshot بودجهٔ مشترک دارند؛ تکرار نام canonical
در aliasهای خام مختلف نیز پیش از کپی PyO3 حساب می‌شود.

مقایسهٔ نهایی Python 3.12.3 و Markdown 3.10.3 با seed برابر `962833`، تعداد ۳۰٬۰۹۹ گراف را بدون اختلاف گذراند: ۱۳٬۹۷۶ اجرای native و ۱۶٬۱۲۳ واگذاری به Python.
ده تست coverage، تمام ۸۸ statement helper و همهٔ خط‌های اجرایی
تازهٔ adapter را اجرا کردند. تست‌های backend در دو حالت ۲۸۶ مورد
داشتند؛ دو skip شناخته‌شده در حالت روشن و subtestهای مختص native
در حالت خاموش ثبت شدند. ماتریس پل‌های قدیمی mention و اعلان و
trigger ربات، در هر حالت ۳۶ تست موفق داشت. Cargo میزبان ۴۰ و ۱۶۲
تست بدون feature و native و Cargo همهٔ featureهای VM، ۲۲۲ تست
موفق و یک integration قدیمی ignored داشتند. lint، mypy، rustfmt
و Clippy موفق بودند. وابستگی‌ها فقط از کش خوانده شدند.

مسیر HTTP و پیش‌فرض استقرار تغییر نکرد؛ شمار عملیات مستقل همان
۲۸ از ۱۷۱ OpenAPI و ۲۸ از ۱۹۰ وب است. renderer کامل، adapter رسانه
و listener زمان‌بندی هنوز کامل نیستند و فایل Python حذف نشد.
[قرارداد و بازتولید](README.md#render-mentions-through-the-guarded-native-inline-bridge)

## انتقال رسانه به planner از PyO3 — ۲۰۲۶-۱۱-۲۰

- کامیت `ee6c09ea7b` با `plan_markdown_native_inline_media`، snapshot تصویر و صوت و سیاست‌های
  MIME، static و Camo را به arena منتقل می‌کند و در کنار خروجی سازگار
  planner، مسیر پیوست‌های معوق و `has_image` می‌دهد. lookup یا مجوز جدید
  صادر نمی‌شود؛ adapter زندهٔ guarded در Django هنوز باقی است.
- ده آزمون مستقیم extension، ترکیب با کانال و اعلان و شکست اتمی را
  پوشش می‌دهند. مقایسهٔ مرجع روی ۱۲۰٬۲۵۲ حالت، ۱۲۰٬۱۶۲ پذیرش و ۹۰
  واگذاری، بدون اختلاف بود؛ mutant حذف پیوست با ۸۶ اختلاف رد شد.
  دو حالت پرچم در مجموعهٔ Markdown و planner، هر کدام ۲۲۸ تست موفق
  داشتند. رابط قبلی در ۱٬۰۹۹ حالت بدون اختلاف ماند.
- Cargo میزبان ۴۰ تست بدون feature و ۱۶۲ تست native و Linux تعداد
  ۲۲۲ تست همهٔ featureها با یک integration قدیمی ignored داشت؛ ساخت release،
  Clippy و lint از کش انجام شدند و بسته‌ای دانلود نشد. پوشش عملیات
  HTTP و بازنشستگی Python تغییر نکرد: ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و
  صفر فایل بازنشسته. این برش ادعای renderer مستقل کامل یا بهبود سرعت
  ندارد.

## اتصال زندهٔ رسانه به planner بومی

- کامیت `54e1867fba` صوت و تصویر آپلودشده را با snapshot مجاز preview
  و جدول MIME و تنظیمات زنده، زیر پرچم قبلی و پیش‌فرض خاموشِ native inline
  به Rust می‌سپارد. درخت و اعلان و اثرهای پیوست با موفقیت کامل اعمال
  می‌شوند؛ نامزد ردشده، ترتیب و تکرار مسیرها و هویت list حفظ می‌شوند.
- دوازده تست تازه و coverage تمام ۹۰ statement helper و خط‌های تازهٔ
  adapter را پوشش دادند. دو حالت پرچم هر کدام ۲۹۸ تست Markdown، planner،
  زمان‌بندی و یادآوری و ۱۷ تست thumbnail همراه پل قبلی آپلود را گذراندند.
- مقایسهٔ extension واقعی ۳۰٬۱۳۵ گراف، شامل ۱۴٬۲۸۲ پذیرش و
  ۱۵٬۸۵۳ واگذاری، بدون اختلاف داشت؛ mutant حذف metadata رسانه با
  ۱۰ اختلاف رد شد. این برش پوشش renderer کامل، مجوز واقعی پیوست یا
  benchmark نیست. CPython 3.12 POSIX و آپلود محلی پوشش دارند؛ snapshot
  ریشهٔ عمومی آپلود ابری هنوز مرحلهٔ بعدی است.
- wheel موجود دوباره استفاده و بسته‌ای دانلود نشد. lint و mypy موفق
  بودند؛ پیش‌فرض، HTTP و بازنشستگی Python تغییر نکردند: ۲۸/۱۷۱ OpenAPI،
  ۲۸/۱۹۰ وب و صفر فایل بازنشسته.

## snapshot آپلود ابری در رسانهٔ بومی

- کامیت `3d74508eda` ریشهٔ عمومی backend استاندارد S3 را از شیء
  مقداردهی‌شدهٔ موجود به planner رسانه می‌دهد. ساخت client، فراخوانی
  helper و درخواست شبکه در مسیر native وجود ندارند؛ backend سفارشی
  یا آماده‌نشده و snapshot نامعتبر به Python واگذار می‌شوند.
- سه تست تازه، معافیت Camo و مرز prefix و port، ترتیب رسانه، guardها
  و نبود constructor و callback را بررسی می‌کنند. helper رسانه با
  ۱۰۲ statement پوشش کامل دارد. مقایسهٔ extension واقعی روی
  ۲۰٬۱۵۳ گراف، شامل ۹٬۶۶۹ پذیرش و ۱۰٬۴۸۴ واگذاری،
  بدون اختلاف بود؛ ترتیب attribute صریحاً مقایسه و mutant معکوس‌کردن آن رد شد. مجموعهٔ مرتبط در هر دو حالت پرچم ۳۲۱ تست داشت.
- wheel و کش موجود استفاده شدند و بسته‌ای دانلود نشد. پرچم، HTTP،
  پیش‌فرض استقرار و بازنشستگی Python تغییر نکردند: ۲۸/۱۷۱ OpenAPI،
  ۲۸/۱۹۰ وب و صفر فایل بازنشسته. highlighting، TeX، preview و listener
  زمان‌بندی همچنان باقی‌اند؛ renderer مستقل کامل یا سرعت بیشتر ادعا نمی‌شود.

## timestamp تقویمی در inline بومی

- `<time:YYYY-MM-DD…>` با ساعت دارای colon، اعشار و offset در Rust
  برنامه‌ریزی می‌شود. متن اصلی atomic می‌ماند و زمان با دقت میکروثانیه
  و قواعد CPython 3.12 به UTC تبدیل می‌شود؛ تاریخ نامعتبر و overflow
  خروجی escapeشدهٔ قبلی را دارند.
- همان پرچم native با پیش‌فرض خاموش، guard هویت type و constructor و
  handler و regex و سقف تجمعی ۸ MiB استفاده می‌شود. شکل PyO3 حفظ شده
  است؛ wheel تازه لازم است و نسخهٔ قدیمی واگذار می‌کند. درخت، اعلان و
  پیوست با هم commit می‌شوند. گراف مشترک با نیاز به HTML و شکل‌های
  فشرده، هفته‌ای و خارج از grammar همچنان fallback دارند.
- هفت تست تازه، profiler بدون callback تبدیل زمان و corpus دارای
  ورودی تقویمی و گراف ساده و مشترک اضافه شدند. این برش renderer کامل،
  benchmark یا عملیات HTTP تازه نیست؛ شمار همان ۲۸/۱۷۱ OpenAPI و
  ۲۸/۱۹۰ وب و صفر فایل Python بازنشسته است.

## قالب فشردهٔ تاریخ و ساعت در Rust

- کامیت `ae902b2c90` پس از برش `5e74804562`، `YYYYMMDD` و ساعت و offset فشرده با انتخاب مستقل
  جداکننده پشتیبانی می‌شوند. اعشار و UTC و حالت‌های خطا همان رفتار
  مرجع را دارند. شکل ناقص، جداکنندهٔ ناسازگار داخل یک تاریخ یا clock
  و هفتهٔ ISO به Python واگذار می‌شوند.
- یک تست Rust و یک تست Python و گسترش corpus کامل گراف اضافه شدند.
  wheel تقویمی حفظ و wheel تازه به‌صورت آفلاین در مسیر جدا نصب شد؛
  وابستگی تازه‌ای دانلود نشد. عملیات HTTP تازه و بازنشستگی فایل Python
  در این برش نیست؛ شمار همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب است.

- مقایسهٔ نهایی extension واقعی با seed برابر `962837` شامل ۶۰٬۱۵۳
  گراف، ۴۴٬۲۸۴ پذیرش و ۱۵٬۸۶۹ واگذاری و صفر اختلاف بود؛ mutant UTC
  با ۱۰ اختلاف از ۱۶۳ حالت رد شد. در هر دو حالت پرچم ۳۲۹ تست OK
  بودند؛ هشت تست coverage تمام خط‌های اجرایی تازهٔ adapter را پوشش دادند.
- Cargo میزبان ۱۶۹ تست native و Linux تعداد ۱۳۱ تست مرتبط با همهٔ
  featureها گذراندند. Clippy همهٔ targetها، lint هدفمند و mypy و README
  موفق بودند؛ هشدارهای مستندهای فارسی با baseline برابر ماندند.
  پیش‌فرض تغییر نکرد و قالب هفتهٔ ISO، HTML و renderer کامل و listener
  همچنان کار باقی‌مانده‌اند. جزئیات و proof در سند تحویل ثبت شده‌اند.

## تاریخ هفته‌ای ISO در planner بومی

- کامیت `446c082835` قالب‌های `YYYY-Www-D` و `YYYYWwwD`، دوشنبه
  بدون روز صریح، اعتبار هفتهٔ ۵۳ و تبدیل سال تقویمی را در Rust
  پشتیبانی می‌کند. جداکنندهٔ رقم و خط تیره مطابق CPython 3.12
  انتخاب می‌شود؛ UTC و خطا و guard و commit اتمیک حفظ شده‌اند.
- extension واقعی ۸۵٬۱۵۳ گراف با صفر اختلاف و آزمون مستقیم تاریخ‌ها
  ۹٬۰۴۷٬۵۶۴ حالت با صفر اختلاف داشت. mutant با ۱۰ اختلاف از ۲۱۸
  حالت رد شد. در هر دو حالت پرچم ۳۴۴ تست OK بودند؛ Cargo میزبان
  ۴۰ تست بدون feature و ۱۷۰ native و Linux تعداد ۱۳۲ تست مرتبط با
  همهٔ featureها گذراند. Clippy، rustfmt و lint شامل mypy موفق بودند.
- wheel آفلاین جدا نصب و کش‌ها و wheelهای مبنا حفظ شدند؛ بسته‌ای
  دانلود نشد. پیش‌فرض، HTTP و بازنشستگی Python تغییر نکردند:
  ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل بازنشسته. باقی‌ماندهٔ renderer
  و listener و شرط بازنشستگی در انتهای سند تحویل آمده‌اند.

## entityهای HTML در planner بومی

- کامیت `f5309c36df` تشخیص نام و عدد entity را با همان
  `ENTITY_RE` مرجع به Rust منتقل می‌کند. HTML stash، درخت، mention
  و پیوست به صورت اتمیک اعمال می‌شوند؛ decode و serializer مرجع
  حفظ شده‌اند و HTML خام فعال نمی‌شود.
- entrypoint تازهٔ `plan_markdown_native_inline_html` اثرهای HTML را
  جدا برمی‌گرداند؛ دو entrypoint قدیمی و wheel قبلی سازگار می‌مانند.
  پرچم همان native inline و پیش‌فرض خاموش است. guardها و بودجهٔ
  تجمعی ۸ MiB در [مستند تحویل](MIGRATION_HANDOFF.md) توضیح داده شده‌اند.
- extension واقعی روی ۴۰٬۱۵۲ گراف، ۲۷٬۸۸۵ پذیرش native و ۱۲٬۲۶۷
  واگذاری و صفر اختلاف داشت؛ mutant حذف اثر HTML با ۱۰ اختلاف از
  ۱۶۲ حالت رد شد. ترتیب attributeها، HTML stash و تمام metadata و
  حفظ ورودی پیش از fallback مقایسه شدند؛ این تست exhaustive نیست.
- در هر دو حالت پرچم ۳۵۰ تست موفق، و چهار تست مستقیم پل، هفت تست
  coverage و probe رندر کامل موفق بودند. Cargo میزبان ۴۰ تست بدون
  feature و ۱۷۲ native و Linux تعداد ۱۳۴ تست مرتبط با همهٔ featureها
  گذراندند. Clippy، rustfmt و lint هدفمند شامل mypy و README پاس شدند.
- wheel تازه جدا و کاملاً آفلاین ساخته شد؛ بسته‌ای دانلود و کشی حذف
  نشد. مسیر HTTP، پیش‌فرض و بازنشستگی فایل Python تغییر نکردند:
  ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و صفر فایل بازنشسته. TeX،
  highlighting، preview و orchestration listener همچنان باقی‌اند.

## لینک‌های خودکار در inline بومی — ۲۰۲۶-۱۱-۲۱

- کامیت `b7b263b8de` matcher و handler لینک خودکار را به arena مستقل
  Rust می‌برد. کلاس word از CPython 3.12 و Unicode 15.0، TLD و scheme
  و file links زنده، تقدم غیرحریص host و مسیر و مرز و punctuation
  مرجع حفظ شده‌اند. sanitizer همان کد موجود Rust است.
- kind جدید ۲۱ و entrypoint دارای snapshot و cache محدود، اثر درخت و
  HTML و اعلان و پیوست را اتمیک نگه می‌دارند. هر سه entrypoint قبلی
  و wheel قدیمی سازگارند؛ تنظیم یا helper نامنطبق fallback دارد.
- extension واقعی روی ۴۵٬۱۵۲ گراف، ۳۴٬۰۷۲ پذیرش native و
  ۱۱٬۰۸۰ واگذاری و صفر اختلاف داشت. oracle مستقل روی
  ۴٬۵۴۸٬۵۶۸ محدوده، شامل تمام scalarهای Unicode در چهار جایگاه، بدون
  اختلاف گذشت. این تست exhaustive همهٔ رشته‌ها یا benchmark نیست.
- ۳۵۷ تست در هر دو حالت، هشت تست coverage، چهار تست مستقیم پل و
  probe رندر کامل موفق بودند؛ همهٔ ۴۷ statement تازهٔ adapter و
  snapshot و ثبت callback پوشش داشتند. Cargo میزبان ۴۰ بدون feature
  و ۱۷۶ native و Linux تعداد ۱۳۸ تست مرتبط با همهٔ featureها گذراند.
  Clippy، rustfmt، lint هدفمند شامل mypy و README و پیام کامیت‌ها پاس شدند.
- بسته‌ای دانلود و cache یا wheel قبلی حذف نشد. پیش‌فرض و HTTP و
  بازنشستگی Python تغییر نکردند: ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل
  بازنشسته. TeX، highlighting، preview و renderer کامل و orchestration
  listener باقی‌اند. جزئیات و شرط بازنشستگی در انتهای مستند تحویل است.

## اجرای محلی KaTeX در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `6d3b0dc580` با `ZULIP_RUST_MARKDOWN_TEX=1` اجرای فرایند
  محلی KaTeX را در Linux به هستهٔ مستقل Rust و پل PyO3 منتقل می‌کند.
  اجرای بدون shell، pipeهای هم‌زمان، آزادشدن GIL، خطاهای ایجاد فرایند،
  بسته‌شدن زودهنگام stdin، descriptorهای ارث‌پذیر و بازنشانی سیگنال
  حفظ می‌شوند. جداسازی ناموجود پیش از اجرای KaTeX به Python واگذار
  می‌شود؛ سه خطای واقعی seccomp، هر کدام دقیقاً یک fallback داشتند.
  KaTeX همچنان JavaScript است؛ locale و decode و newline و strip،
  کلاینت سرویس و تبدیل HTML به LaTeX در Python باقی‌اند. پرچم مستقل
  و پیش‌فرض خاموش است؛ wheel قدیمی و سیستم غیر Linux fallback دارند.
  ۴۳۴ اجرای واقعی، شامل ۴۶ موفق و ۳۸۸ ناموفق، بدون اختلاف گذشت؛
  mutant حذف display-mode با ۱۳ اختلاف رد شد. ۱۴ تست جدید Django،
  ۹ تست مستقیم و ۳۷۱ تست در هر دو حالت موفق بودند؛ حالت روشن دو
  skip شناخته‌شدهٔ RabbitMQ داشت. coverage همهٔ ۱۵ statement تازهٔ
  adapter و probe سه رندر کامل را ثبت کرد. میزبان ۴۰ تست Cargo
  بدون feature و ۱۸۲ native و Linux تعداد ۱۱۸ library و ۲۶ integration
  مرتبط با همهٔ featureها را گذراندند؛ Clippy و lint و mypy موفق بودند.
  wheel جدا و تمام وابستگی‌ها آفلاین بودند؛ هیچ package یا کش وابستگی
  حذف نشد. خروجی‌های کامپایل قدیمی برای فضا پس از آرشیو و بررسی hash
  کنار گذاشته شدند. شواهد، محدودیت‌ها و گام بعد در بخش TeX سند تحویل‌اند.
  پیش‌فرض، HTTP و بازنشستگی فایل Python تغییر نکردند:
  ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل بازنشسته.

## تشخیص TeX در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `16a03429b9` با پرچم مستقل و پیش‌فرض خاموش
  `ZULIP_RUST_MARKDOWN_TEX_SYNTAX=1` delimiter، مرز Unicode و
  captureهای legacy Pattern را به Rust منتقل می‌کند. الگو و runtime
  نامنطبق، Unicode پشتیبانی‌نشده، surrogate، ورودی بزرگ و wheel قدیمی
  fallback دارند. planner قبل از renderer واگذار می‌شود؛ HTML stash
  و ترتیب فراخوانی همان مسیر قبلی‌اند. این handler کامل TeX نیست.
- ۶٬۶۶۳٬۸۱۲ مقایسه با الگوی زندهٔ Python و صفر اختلاف، mutant با
  ۱۲ اختلاف از ۱۸ مورد، هفت تست Django، دو تست مستقیم و ۳۷۸ تست
  در هر دو حالت موفق بودند. coverage و سه رندر کامل با تمام metadata
  و wheel قدیمی نیز بررسی شدند. Linux تعداد ۱۴۷ تست Cargo مرتبط
  گذراند و Clippy، rustfmt و lint شامل mypy و README موفق بودند.
- دانلود بسته انجام نشد؛ wheelها و کش dependency حفظ شدند. کمبود
  فضا و بازیابی محیط و آرشیو خروجی کامپایل در سند تحویل ثبت شده‌اند.
  مسیر HTTP، پیش‌فرض و شمار بازنشستگی Python تغییر نکردند:
  ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل بازنشسته.
  [جزئیات و گام بعد](MIGRATION_HANDOFF.md)

## handlerهای TeX در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `035f977980` با `ZULIP_RUST_MARKDOWN_TEX_HANDLERS=1`
  handlerهای inline و بلوک math را در جایگاه قبلی callback اجرا می‌کند.
  renderer، ElementTree و helperهای Python باقی‌اند؛ planner پیش از
  رندر TeX واگذار می‌شود. خطا و stash تکرار نمی‌شوند و wheel قدیمی
  fallback دارد. ۴۰٬۰۲۶ مقایسه بدون اختلاف، ۳۹۰ تست در هر حالت و
  شش رندر واقعی با metadata برابر موفق بودند. نه statement تازهٔ
  adapter پوشش دارند؛ lint و mypy و Clippy موفق بودند. ساخت آفلاین
  بود و کش و wheelهای قبلی حفظ شدند. HTTP و پیش‌فرض تغییر نکردند:
  ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل Python بازنشسته.
  [شواهد و محدودیت‌ها](MIGRATION_HANDOFF.md)

## تبدیل HTML ریاضی به LaTeX خام — ۲۰۲۶-۱۱-۲۱

- کامیت `5f7c72295e` با `ZULIP_RUST_RAW_LATEX=1` کنترل تبدیل
  محتوای اعلان و ایمیل را به Rust می‌برد؛ lxml و XPath باقی‌اند.
  انتخاب دقیق، annotation خالی، tail، snapshot تودرتو و تغییرهای جزئی
  هنگام خطا حفظ می‌شوند. ۲۰٬۰۰۶ درخت بدون اختلاف، ده تست تازه و
  ۴۲۲ تست در هر دو حالت موفق بودند؛ پنج statement تازهٔ adapter
  پوشش دارند. چهار رندر واقعی و wheel قبلی نیز metadata و درخت و
  push برابر داشتند. Cargo، Clippy، mypy و lint هدفمند موفق بودند.
  ساخت آفلاین بود؛ کش و wheelهای قبلی حفظ شدند. HTTP و پیش‌فرض
  تغییر نکردند: ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل بازنشسته.
  [قرارداد](README.md#convert-katex-html-to-raw-latex-through-rust)

## پاسخ سرویس KaTeX در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `8460d8d74d` با `ZULIP_RUST_KATEX_RESPONSE=1` تصمیم‌های
  پاسخ، decode و strip و log خطای سرویس را به Rust می‌برد. transport
  و گرفتن خطای درخواست در Python باقی‌اند. ۲۰٬۰۶۰ مقایسه بدون اختلاف،
  نه تست تازه و ۴۳۱ تست در هر دو حالت موفق بودند؛ پنج statement
  تازه یا تغییریافته پوشش دارند. probe واقعی localhost برای wheel
  تازه و قبلی هر کدام ۱۴ درخواست با فرم، نتیجه و log برابر داشت؛
  رندر کامل و metadata نیز با CLI برابر بود. Cargo، Clippy، mypy و
  lint هدفمند موفق بودند. ساخت و نصب آفلاین بود؛ هیچ کش یا wheel
  قبلی حذف نشد. این کلاینت HTTP بومی یا بازنشستگی فایل Python نیست.
  پیش‌فرض و HTTP تغییر نکردند: ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر
  فایل بازنشسته.
  [قرارداد](README.md#handle-katex-service-responses-through-rust)

## خروجی CLI در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `f6b57a4d05` با همان `ZULIP_RUST_MARKDOWN_TEX=1` پردازش
  UTF-8 معتبر، newline و strip خروجی CLI را بومی می‌کند. codecهای
  دیگر و خطاهای decode مسیر Python دارند و subprocess تکرار نمی‌شود.
  ۱٬۲۳۲٬۱۰۴ مقایسه بدون اختلاف، شش تست تازه و ۴۳۷ تست در هر دو
  حالت موفق بودند. هر سه statement تازهٔ adapter پوشش دارند. پنج
  رندر واقعی و wheel قبلی تمام metadata برابر داشتند. Cargo، Clippy،
  mypy و lint هدفمند موفق بودند؛ ساخت و نصب آفلاین بود. locale،
  encode ورودی و transport سرویس هنوز Python هستند؛ فایل بازنشسته
  نشد. HTTP و پیش‌فرض همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب باقی‌اند.
  [قرارداد](README.md#normalize-katex-cli-output-through-rust)

## کنترل highlighting بلوک کد در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `dd45bd6736` با `ZULIP_RUST_CODE_HIGHLIGHT=1` با پیش‌فرض خاموش، کش تنظیمات و ساخت
  highlighter و metadata زبان را از طریق PyO3 کنترل می‌کند. Pygments،
  lxml، header parsing و گرفتن خطای hilite در Python باقی‌اند. ۵٬۰۷۰
  مقایسه شامل ۵۰۹ خطا بدون اختلاف و پنج رندر کامل با همهٔ metadata
  برابر بودند؛ wheel قبلی نیز fallback را گذراند. نه تست تازه و
  ۴۴۶ تست در هر دو حالت موفق بودند؛ سیزده statement adapter پوشش
  دارند. Cargo، Clippy، mypy و lint هدفمند موفق بودند. ساخت و نصب آفلاین
  بود و هیچ cache یا wheel قبلی حذف نشد. این یک renderer مستقل نیست؛
  شمار HTTP همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و بازنشستگی Python صفر است.
  [قرارداد](README.md#orchestrate-fenced-code-highlighting-through-rust)

## parser بومی header بلوک کد — ۲۰۲۶-۱۱-۲۱

- کامیت `ad1071ff68` با `ZULIP_RUST_CODE_HEADER=1` و پیش‌فرض خاموش،
  syntax خط اول و عادی‌سازی LF را در Rust انجام می‌دهد. lowercase و
  تبدیل شمارهٔ خطوط هنوز Python هستند. ۳٬۴۹۴٬۱۶۹ مقایسه بدون اختلاف،
  هشت تست تازه و ۴۵۴ تست در هر دو حالت موفق بودند؛ هر ۱۶ statement
  تازه پوشش دارند. هفت رندر کامل و wheel قبلی با تمام metadata برابر
  بودند. Cargo، Clippy، mypy و lint موفق بودند. ساخت و نصب آفلاین بود
  و cacheها حفظ شدند. شمار HTTP همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و
  بازنشستگی Python صفر است.
  [قرارداد](README.md#parse-fenced-code-headers-through-rust)

## escape بومی HTML بلوک کد — ۲۰۲۶-۱۱-۲۱

- کامیت `b34b7a149f` با همان `ZULIP_RUST_CODE_HIGHLIGHT=1` و
  پیش‌فرض خاموش، escape بلوک کد غیرفعال یا خطادار را در Rust انجام
  می‌دهد. ۱٬۱۸۸٬۰۵۶ مقایسه بدون اختلاف، شش تست تازه و ۴۶۰ تست در
  هر دو حالت موفق بودند؛ هر پنج statement تازه پوشش دارند. چهار
  رندر کامل با context لاگ و همهٔ metadata و wheel قبلی برابر بودند.
  Cargo، Clippy، mypy و lint موفق بودند؛ ساخت و نصب آفلاین و کش‌ها
  محفوظ بودند. Pygments و lxml و renderer کامل هنوز باقی‌اند. شمار
  HTTP همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و بازنشستگی Python صفر است.
  [قرارداد](README.md#escape-fenced-code-html-through-rust)

## انتخاب مشترک fence نقل‌قول در Rust — ۲۰۲۶-۱۱-۲۱

- کامیت `d49da6b896` با همان `ZULIP_RUST_MARKDOWN_FENCES=1` و
  پیش‌فرض خاموش، scanner موجود یادآوری را برای helper عمومی انتخاب
  fence مشترک می‌کند. ۳٬۴۹۳٬۴۵۴ مقایسه بدون اختلاف، شش تست تازه و
  ۷۴۵ تست در هر دو حالت موفق بودند؛ هر پنج statement تازه پوشش
  دارند. quote reply، گزارش، onboarding و webhookهای GitHub و GitLab
  نیز تست شدند. سه رندر کامل با متن و metadata و wheel قبلی برابر
  بودند. Cargo، Clippy، mypy و lint موفق و ساخت و نصب آفلاین بودند؛
  کش‌ها حفظ شدند. HTTP همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و صفر فایل
  Python بازنشسته است.
  [قرارداد](README.md#choose-unused-quote-fences-through-rust)

## تکمیل حصارهای باز — ۲۱ نوامبر ۲۰۲۶

`ZULIP_RUST_MARKDOWN_BLOCKS=1` علاوه بر planner موجود، helper عمومی
`close_unclosed_fences` را از طریق `close_unclosed_markdown_fences`
به نرمال‌ساز و planner Rust متصل می‌کند؛ ورودی اصلی حفظ و حصارها به
ترتیب معکوس nesting اضافه می‌شوند. این مسیر برای ورودی‌های پذیرفته‌شده
دیگر Markdown و handlerهای Python را جهت تشخیص حصار نمی‌سازد.
wheel قدیمی، subclass، surrogate، متن بیش از ۸ MiB و زبان پیش‌فرض غیر
ASCII fallback دارند. flag پیش‌فرض خاموش، شمار HTTP مستقل ۲۸/۱۷۱
OpenAPI و ۲۸/۱۹۰ وب و بازنشستگی Python صفر باقی است.
[شواهد و کار باقی‌مانده](MIGRATION_HANDOFF.md)

## نرمال‌سازی مقدارهای header بلوک کد — ۲۱ نوامبر ۲۰۲۶

پرچم موجود و خاموش `ZULIP_RUST_CODE_HEADER` اکنون lowercase زبان ASCII و
شماره‌خط ASCII با علامت و underscore معتبر در محدودهٔ signed 64-bit را
در Rust انجام می‌دهد. Unicode، عدد بزرگ، token حداقل ۶۴۰ بایتی، helper
سفارشی و wheel قدیمی مسیر Python دارند؛ ترتیب تغییر وضعیت و خطا حفظ است.
۱٬۲۲۰٬۵۶۹ مقایسهٔ مستقیم بدون اختلاف، ۷۵۴ تست در هر دو حالت و هفت رندر
کامل برابر با wheel تازه و قبلی ثبت شدند. وابستگی یا دانلود تازه و
بازنشستگی فایل Python وجود ندارد. شمار HTTP همان ۲۸/۱۷۱ OpenAPI و
۲۸/۱۹۰ وب است. جزئیات و محدودیت‌ها در آخرین بخش سند تحویل و
[قرارداد](README.md#normalize-fenced-code-header-values-through-rust) آمده‌اند.

## درخواست سرویس و ورودی CLI در Rust — ۲۱ نوامبر ۲۰۲۶

- کامیت `ff708a66c5` با پرچم موجود و خاموش `ZULIP_RUST_KATEX_RESPONSE`
  ساخت درخواست KaTeX را به Rust می‌برد؛ `KatexSession`، HTTP client،
  timeout و مرز catch و logging همان قبلی‌اند. قابلیت request و response
  مستقل است. ۲۰٬۰۶۰ مقایسه بدون اختلاف، شش تست تازه، پانزده تست coverage
  و رگرسیون نهایی ۷۶۰ تستی در هر دو حالت موفق بودند. چهار statement
  تازه پوشش دارند؛ پنج رندر کامل و probe واقعی loopback با wheel تازه
  و قبلی برابر بودند. jobهای اولیهٔ هم‌پوشان متوقف و تأیید نهایی ترتیبی
  انجام شد. کلاینت HTTP مستقل یا بازنشستگی Python نیست.
  [قرارداد](README.md#issue-katex-service-requests-through-rust)
- کامیت `4b73c2f8ff` با پرچم موجود و خاموش `ZULIP_RUST_MARKDOWN_TEX`
  انتخاب encoding و تبدیل رشتهٔ معمولی UTF-8 به stdin را بومی می‌کند.
  codecها و encoder سفارشی و خطاهای surrogate مسیر Python دارند؛
  ترتیب fallback و شروع process حفظ است. ۱٬۳۵۴٬۱۷۲ مقایسه بدون اختلاف،
  هفت تست تازه، ۲۷ تست coverage و رگرسیون ۷۶۷ تستی در هر دو حالت
  موفق بودند. پنج statement تازه یا جایگزین‌شده پوشش دارند؛ پنج رندر
  واقعی و تمام metadata با wheel تازه و قبلی برابر بودند.
  [قرارداد](README.md#select-and-encode-katex-cli-input-through-rust)

Cargo library، Clippy تمام targetها، rustfmt میزبان، lint شامل mypy و
README موفق بودند؛ کل integrationهای Cargo اجرا نشدند. ساخت و نصب
آفلاین و بدون دانلود package یا وابستگی تازه بود؛ cacheها و wheelهای
قبلی حفظ شدند. HTTP مستقل و پیش‌فرض تغییر نکرده‌اند: ۲۸/۱۷۱ OpenAPI،
۲۸/۱۹۰ وب و صفر فایل Python بازنشسته. main planner هنوز به preflight
گراف و اثرهای deferred و حفظ وضعیت exception نیاز دارد.
[شواهد و کار باقی‌مانده](MIGRATION_HANDOFF.md)

## decode پاسخ موفق KaTeX در Rust — ۲۰۲۶-۱۱-۲۱

- `7bc4a1a69a` با پرچم موجود و خاموش `ZULIP_RUST_KATEX_RESPONSE=1`،
  UTF-8 decode و trim پاسخ موفق exact bytes را در Rust انجام می‌دهد.
  newline داخلی حفظ می‌شود؛ UTF-8 نامعتبر و decoder سفارشی رفتار قبلی دارند.
- ۱٬۱۹۷٬۸۶۱ مقایسه با Python بدون اختلاف، ۱۲ تست متمرکز و رگرسیون ۷۷۰
  تستی در هر دو حالت موفق بودند. probe واقعی loopback با wheel تازه و قبلی
  نتیجه، خطا، لاگ و تمام metadata را برابر یافت. وابستگی یا دانلود تازه نیست.
- این پل PyO3 است؛ شمار HTTP مستقل همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و
  بازنشستگی فایل Python صفر است.
  [قرارداد](README.md#decode-successful-katex-http-responses-through-rust)

## پیش‌بررسی گراف TeX بدون رندر — ۲۰۲۶-۱۱-۲۱

- `bf18a4aa13` API خالص `markdown_tex_preflight::preflight` را اضافه
  می‌کند؛ تمام ترکیب‌های موفقیت و شکست معمول، حداکثر شش فرمول، پیش
  از دریافت آرگومان‌های renderer بررسی می‌شوند. stash، شمارندهٔ HTML
  و متن مصرفی لینک‌ها برای هر شاخه جدا هستند؛ خطای دیرهنگام کل گراف
  را پیش از هر effect واگذار می‌کند. انتخاب نتیجه handler اجرا نمی‌کند.
- نه تست تازه، ۹۶٬۸۶۴ مقایسه با Python شامل ۸۲٬۰۷۶ حالت پذیرفته‌شده
  بدون اختلاف و رگرسیون ۳۲۰ تستی در هر دو حالت موفق بودند. Cargo و
  Clippy منتخب، rustfmt و lint شامل mypy موفق‌اند؛ دانلود package صفر است.
- این API هنوز به adapter متصل نیست. checkpoint و حفظ وضعیت هنگام
  exception و سنجش هزینه پیش‌نیاز فعال‌سازی‌اند؛ Python و HTTP مستقل
  تغییری نکرده‌اند: ۲۸/۱۷۱ OpenAPI، ۲۸/۱۹۰ وب و صفر فایل بازنشسته.
  [قرارداد](README.md#preflight-deferred-tex-outcomes-without-rendering)
  [شواهد و گام بعد](MIGRATION_HANDOFF.md)

## checkpointهای renderer و ادامهٔ یک‌بارمصرف TeX — ۲۰۲۶-۱۱-۲۱

- `ec1f724215` به API خالص preflight، checkpoint پیش از هر renderer و
  `begin/body/complete` اضافه می‌کند. continuation فقط یک بار مصرف می‌شود؛
  انتخاب نتیجه handler یا fallback اجرا نمی‌کند. بودجهٔ مشترک گراف و متن
  checkpointها را هم شامل می‌شود؛ اثرهای آینده زودتر اعمال نمی‌شوند.
- هفت تست تازه، ۳۶۶٬۴۸۰ مقایسهٔ وضعیت exception شامل
  ۹۸٬۴۳۶ پذیرفته‌شده و ۱۲۱٬۰۸۰ مقایسهٔ حالت نهایی شامل
  ۱۰۱٬۰۵۲ پذیرفته‌شده بدون اختلاف بودند. دو mutant رد شدند؛ ۳۲۰
  تست در هر حالت، Cargo و Clippy منتخب و lint شامل mypy موفق بودند.
- API هنوز adapter پایتون ندارد. اعمال checkpoint با هویت و اثرهای درست
  در host و سنجش هزینه گام بعدند. وابستگی و دانلود package تازه صفر است؛
  cacheها و wheelها حفظ‌اند. HTTP مستقل همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰
  وب و بازنشستگی Python صفر است.
  [قرارداد](README.md#checkpoint-deferred-tex-before-each-renderer-call)
  [شواهد و کار بعدی](MIGRATION_HANDOFF.md)

## اعمال host checkpoint در Rust — ۲۰۲۶-۱۱-۲۱

- `566c91f6e7` ابزار داخلی `MarkdownInlineCheckpoint` را اضافه می‌کند:
  هویت Elementها و attributeها، stash و parent map حفظ می‌شود؛ HTML و
  پیوست فقط suffix تازه می‌گیرند و metadata با حالت قبلی ادغام می‌شود.
  خطای اعمال، وضعیت نیمه‌تمام و exception اصلی را نگه می‌دارد و retry
  را رد می‌کند. چرخه‌های ارجاع Python در GC شرکت می‌کنند.
- ده تست تازه، ۱۵۱٬۹۷۶ مقایسهٔ وضعیت در ۶۱٬۰۸۰ زنجیره بدون اختلاف،
  mutant ده‌اختلافی، ۳۳۰ تست در هر حالت و Cargo و Clippy و lint منتخب
  موفق بودند. package و وابستگی تازه صفر و wheelها و cacheها حفظ‌اند.
- هنوز اتصال renderer، guardهای زنده و قرارداد aliasهای ancestor و
  تغییرات callback و سنجش هزینه باقی است. ابزار consumer تولیدی ندارد؛
  مسیر و پرچم پیش‌فرض و بازنشستگی Python تغییری نکرده‌اند: ۲۸/۱۷۱
  OpenAPI، ۲۸/۱۹۰ وب و صفر فایل Python بازنشسته.
  [قرارداد](README.md#apply-cumulative-inline-checkpoints-to-python-objects)
  [شواهد و گام بعد](MIGRATION_HANDOFF.md)

## صفحه‌بندی فهرست گروه‌های SCIM در Rust

- مسیر مرحله‌ای `GET /scim/v2/Groups` شمار کل، صفحهٔ گروه‌های فعال و
  اعضای انسانی فعال و مستقیم را در یک دستور PostgreSQL می‌خواند. ترتیب
  گروه‌ها و اعضا بر اساس شناسه است. صفحه‌ای که بیش از ۱۰٬۰۰۰ ردیف گروه
  و عضو دارد به Django واگذار می‌شود.
- پاسخ خام و سرآیندهای پنج حالت فهرست گروه با Django یکسان بودند؛ ۲۷
  درخواست بازپخش، ۱۵ درخواست TLS از nginx و سه تست PostgreSQL موفق
  بودند. میانهٔ ۲۰ درخواست در دادهٔ آزمایشی برای Django داخل فرایند
  ۴۰٫۶۸۷ میلی‌ثانیه و برای Rust محلی ۲٫۷۲۱ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-individual-scim-reads)

## فیلترهای سادهٔ فهرست SCIM در Rust

- Rust یک عبارت مقایسهٔ ساده روی نام کاربری، نام کامل، وضعیت کاربر یا
  نام گروه را در شمار کل و صفحه اعمال می‌کند. مقادیر با پارامتر PostgreSQL
  ارسال می‌شوند و مقایسهٔ نام کاربری از همان `upper()` مسیر Django
  استفاده می‌کند. عبارت‌های ترکیبی و نحو باقی‌مانده به Django ارجاع می‌شوند.
- ۵۳ درخواست با پاسخ Django و ۲۸ درخواست از nginx روی TLS بررسی شدند.
  برای فهرست فیلترشدهٔ کاربران، میانهٔ ۲۰ درخواست در کلاینت آزمون داخل
  فرایند Django برابر ۹٫۱۵۵ و در Rust محلی برابر ۱٫۴۳۳ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-individual-scim-reads)

## جست‌وجوی کاربران SCIM در Rust

- `POST /scim/v2/Users/.search` همان فیلترهای سادهٔ کاربر را اجرا می‌کند.
  اولویت فیلتر JSON و صفحه‌بندی از query string مطابق Django است و
  پاسخ `Location` نشانی جست‌وجوی سازمان را دارد.
- درخواست خالی، طرح نامعتبر SearchRequest و فیلتر غایب، `null` یا خالی
  پس از تطبیق توکن و سازمان فعال همان پاسخ ۴۰۰ Django را می‌گیرند.
- بازپخش ۶۵ حالت مرجع و ۴۴ بررسی TLS، برابری پاسخ‌های پشتیبانی‌شده و
  حفظ روش و بدنهٔ درخواست در واگذاری از nginx به uWSGI را تأیید کردند.
  میانهٔ ۲۰ جست‌وجو در Django با کلاینت آزمون داخل فرایند ۸٫۴۷۵ و در
  Rust محلی ۱٫۷۸۹ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-individual-scim-reads)

## خواندن فیلدهای سفارشی SCIM

- مسیرهای خواندن کاربر، فهرست و جست‌وجو مقادیر فیلدهای سفارشی
  نگاشت‌شده را از همان سازمان می‌خوانند. فیلدهای بدون مقدار ذخیره‌شده
  حذف می‌شوند. فیلتر این فیلدها در Django انجام می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-custom-profile-field-reads)

## تغییر فیلدهای سفارشی کاربر در SCIM

- مسیر مرحله‌ای PATCH متن، تاریخ، پیوند، ضمیر، شناسهٔ حساب خارجی و
  گزینهٔ فهرست را در چند فیلد نگاشت‌شده و به ترتیب درخواست جایگزین
  می‌کند. رویداد فیلد و اعلان
  حساب فعال پس از ثبت تراکنش منتشر می‌شوند.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-custom-profile-patch)
- PUT فیلدهای سفارشی را به ترتیب نگاشت سازمان تغییر می‌دهد و تغییرهای
  هر حساب فعال را در یک پیام خصوصی می‌آورد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-custom-profile-put)
- POST مقادیر فیلدهای پشتیبانی‌شده را هنگام ساخت حساب ثبت می‌کند.
  رویدادهای فیلد و اعلان تغییر بعد از پیام خوشامد منتشر می‌شوند.
  [روش فعال‌سازی مرحله‌ای](README.md#add-custom-fields-at-account-creation)

## صفحه‌بندی SCIM

- فهرست کاربران، فهرست گروه‌ها و جست‌وجوی کاربران SCIM صفحه‌بندی
  عددی ASCII و پاسخ‌های ۴۰۰ Django برای ورودی نامعتبر را پوشش
  می‌دهند. برش منفی نتایج فیلترشده تا سقف ۱۰۰ منبع در Rust انجام می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-individual-scim-reads)

## به‌روزرسانی کاربران SCIM بدون مسیر فیلد

- در `PATCH /scim/v2/Users/{id}`، Rust عملیات `replace` بدون
  `path` را برای فیلدهای پشتیبانی‌شده می‌پذیرد. تغییر نام و سپس
  فعال‌سازی، و غیرفعال‌سازی و سپس تغییر نام، ترتیب کلیدهای JSON را
  حفظ می‌کنند. تغییر نام حساب فعال به Django واگذار می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-profile-names-through-put)

## به‌روزرسانی گروه‌های SCIM بدون مسیر فیلد

- در `PATCH /scim/v2/Groups/{id}`، Rust عملیات `replace` بدون
  `path` را برای نام و اعضای مستقیم گروه می‌پذیرد. تغییرات و
  اعلان‌ها به ترتیب کلیدهای JSON انجام می‌شوند. دنباله‌ای از عملیات
  پشتیبانی‌شده در یک تراکنش و به ترتیب درخواست اجرا می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-group-replacement)

## تغییرمسیر ورود و دسکتاپ با نشست فعال

- Rust درخواست‌های `GET` و `HEAD` روی `/accounts/login/` و `/desktop_home/`
  را برای نشست ورود ایمیلی کاربر فعال در سازمان تنظیم‌شده بررسی می‌کند.
  این مسیر آزمایشی به استقرار بدون 2FA محدود است.
- ۱۲ پاسخ با Django از نظر وضعیت، مقصد، هدر و بدنه یکسان بودند. ۲۸ حالت
  واگذاری در nginx روی TLS بررسی شدند. نشست‌های PostgreSQL قبل و بعد
  یکسان بودند. میانهٔ ۲۰ تغییرمسیر ورود ۶٫۶۶۴ میلی‌ثانیه در کلاینت آزمون
  داخل فرایند Django، ۱٫۱۵۲ میلی‌ثانیه در Rust محلی و ۳٫۵۷۰ میلی‌ثانیه
  از طریق nginx محلی بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-redirects-for-signed-in-browsers)

## تغییرمسیر اعلان غیرفعال‌سازی برای سازمان فعال

- Rust درخواست ناشناس `GET` و `HEAD` را روی
  `/accounts/deactivated/` و همان مسیر با پیشوند زبان پیکربندی‌شده
  به صفحهٔ ورود هدایت می‌کند. صفحهٔ سازمان غیرفعال در Django اجرا می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-localized-deactivation-notice-redirects)

## ارسال فرم انتخاب سازمان

- Rust درخواست `POST /accounts/go/` و معادل‌های دارای پیشوند زبان را
  برای سازمان‌های تنظیم‌شده بررسی می‌کند. پس از اعتبارسنجی CSRF و یافتن
  سازمان در PostgreSQL، مرورگر را به مقصد ورود آن سازمان هدایت می‌کند.
  Django پاسخ درخواست‌های خارج از این تنظیمات را می‌دهد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-native-organization-selector-submissions)

## فرم‌های ساخت سازمان عادی و آزمایشی

- Rust نسخه‌های صادرشدهٔ `GET` و `HEAD` را روی `/new/` و
  `/new/demo/`، با و بدون پیشوند زبان، همراه کوکی و توکن CSRF پاسخ
  می‌دهد. Django ارسال فرم و ایجاد سازمان را انجام می‌دهد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-anonymous-organization-creation-forms)

## آغاز ورود با REMOTE_USER در Rust

- Rust درخواست ناشناس `GET` و `HEAD` روی `/accounts/login/start/sso/`
  را با همان ترتیب و کدگذاری پارامترهای Django به `/accounts/login/sso/`
  می‌فرستد. همین تغییرمسیر برای پیشوند زبان‌های پیکربندی‌شده فعال می‌شود.
  صفحهٔ ورود دسکتاپ و احراز هویت `REMOTE_USER` در Django هستند.
- ۲۲ پاسخ با Django یکسان بودند. ۹ حالت واگذاری روی nginx و هر ۱۷ تست
  Django مربوط به REMOTE_USER موفق بودند. میانهٔ ۲۰ تغییرمسیر در کلاینت
  آزمون Django برابر ۲٫۶۰۷ میلی‌ثانیه، در Rust محلی ۰٫۷۶۶ و از طریق
  nginx محلی ۳٫۵۹۹ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-the-remote_user-sign-in-redirect)

## تغییرمسیرهای دائمی مستندات API و سیاست‌ها

- Django و Rust مقصدهای ۱۳ نشانی قدیمی را از یک فایل می‌خوانند. مسیر
  مرحله‌ای برای `GET` و `HEAD` ناشناس همان ۳۰۱ را بدون query string
  اولیه برمی‌گرداند.
- هر ۵۲ بازپخش پاسخ Django و ۹ بررسی واگذاری nginx موفق بودند. میانهٔ
  ۲۰ تغییرمسیر در کلاینت آزمون Django برابر ۰٫۸۰۱ میلی‌ثانیه، در Rust
  محلی ۰٫۳۷۵ و از طریق nginx محلی ۴٫۱۶۵ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-legacy-documentation-redirects)

## فیلترهای ترکیبی SCIM

- Rust عملگرهای `and`، `or` و `not (...)` و گروه‌بندی با پرانتز را برای
  فهرست کاربران و گروه‌ها و جست‌وجوی کاربران پشتیبانی می‌کند. ترتیب
  ارزیابی مطابق Django است و کل عبارت داخل قید سازمان اعمال می‌شود.
- ۷۹ درخواست با پاسخ مرجع Django و ۵۸ حالت روی nginx TLS بررسی شدند.
  میانهٔ ۲۰ درخواست فهرست گروه با فیلتر ترکیبی ۱۳٫۴۷۷ میلی‌ثانیه در
  کلاینت آزمون Django و ۱٫۸۸۷ میلی‌ثانیه در Rust محلی بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-individual-scim-reads)

## ایجاد گروه بدون عضو در SCIM

- `POST /scim/v2/Groups` برای ایجاد گروه بدون عضو در مسیر مرحله‌ای Rust
  قابل فعال‌سازی است. پاسخ ۲۰۱، مجوزهای سیستمی، رکورد حسابرسی و اعلان
  RabbitMQ با مرجع Django تطبیق داده شدند.
- بازپخش مستقیم و nginx روی TLS گذشت. دو درخواست هم‌زمان برای یک نام
  فقط یک گروه و یک اعلان ساختند. نبود مسیر اعلان، رکورد گروه، رکورد
  پایه و حسابرسی را برگرداند. میانهٔ ۲۰ ساخت گروه در کلاینت آزمون
  Django با ثبت رویداد به‌جای ارسال واقعی ۱۳٫۰۵۸، در Rust محلی با
  RabbitMQ برابر ۷٫۳۷۷ و از طریق nginx محلی ۱۰٫۳۴۷ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-group-creation)

## ایجاد گروه SCIM با اعضای اولیه

- Rust تا ۱۰۰ شناسهٔ اولیه را بررسی می‌کند، تکراری‌ها را حذف می‌کند و
  گروه، عضویت و حسابرسی را در یک تراکنش می‌نویسد. عضو سازمان دیگر یا
  شناسهٔ ناشناخته قبل از تغییر داده به Django واگذار می‌شود. نام
  تکراری در همان سازمان پیش از بررسی اعضا پاسخ ۴۰۹ با نوع
  `uniqueness` می‌گیرد. گروه غیرفعال هم نام خود را حفظ می‌کند.
- بازپخش PostgreSQL، RabbitMQ و nginx، ترتیب اعضای اعلان Django و
  برابری پاسخ، مجوزها و حسابرسی را تأیید کرد. میانهٔ ۲۰ ساخت گروه با
  اعضای اولیه در Django با ثبت رویداد ۲۲٫۱۶۶، در Rust محلی با RabbitMQ
  برابر ۷٫۱۳۸ و از طریق nginx محلی ۱۲٫۲۴۰ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-group-creation)

## تغییرنام گروه SCIM

- Rust درخواست `PATCH` با یک عملیات `replace displayName` را برای گروه
  فعال سازمان تنظیم‌شده اجرا می‌کند. نام فعلی بدون ثبت تغییر یا اعلان
  برمی‌گردد. تغییر واقعی همراه با حسابرسی و اعلان RabbitMQ انجام می‌شود.
- هفت حالت Django در بازپخش مستقیم و nginx بررسی شدند. دو تغییرنام
  هم‌زمان رویدادها را به ترتیب ثبت حسابرسی منتشر کردند. نبود مسیر اعلان
  نام و حسابرسی را برگرداند. میانهٔ ۲۰ تغییرنام در کلاینت آزمون Django
  با ثبت رویداد ۱۸٫۷۲۵، در Rust محلی با RabbitMQ برابر ۸٫۵۳۵ و از طریق
  nginx محلی ۱۱٫۷۰۹ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-group-renames)

## تغییر عضویت گروه در SCIM

- Rust اضافه‌کردن، حذف و جایگزینی اعضا را شامل حذف تک‌عضو Okta اجرا
  می‌کند. ترتیب اعلان حذف و سپس اضافه، عضویت کاربر غیرفعال و حسابرسی با
  Django تطبیق داده شدند. تغییرهای مؤثر بر صورتحساب یا دسترسی به اطلاعات
  کانال به Django واگذار می‌شوند.
- هفت حالت Django، واگذاری nginx، بازگردانی تراکنش هنگام نبود مسیر
  اعلان و رگرسیون تغییرنام گذشتند. میانهٔ ۲۰ تغییر عضویت در کلاینت
  آزمون Django با ثبت رویداد ۳۱٫۱۶۴، در Rust محلی با RabbitMQ برابر
  ۸٫۸۹۰ و از طریق nginx محلی ۹٫۰۹۶ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-group-membership-changes)

## تغییر نام نمایشی کاربر در SCIM

- Rust درخواست `PATCH` با یک عملیات `replace name.formatted` را برای
  حساب انسانی غیرفعال همان سازمان اجرا می‌کند. پاسخ، ثبت ممیزی بدون
  کاربر عامل، حذف کلیدهای Memcached و گیرندگان اعلان با Django تطبیق
  داده شدند. تغییر نام کاربر فعال که پیام خصوصی لازم دارد به Django
  واگذار می‌شود.
- هشت حالت مرجع روی HTTP مستقیم و TLS بررسی شدند. دو تغییرنام هم‌زمان
  اعلان‌ها را به ترتیب ممیزی فرستادند. نبود مسیر اعلان، نوشتن نام و
  ممیزی را پیش از پاک‌سازی کش برگرداند. میانهٔ ۲۰ تغییر در کلاینت
  آزمون Django برابر ۲۰٫۳۲۰، با Rust و اتصال HTTP محلی ۱۱٫۹۱۵ و از
  طریق nginx روی TLS محلی ۱۴٫۰۸۱ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-profile-name-changes)

## تغییر ایمیل کاربر در SCIM

- `PATCH /scim/v2/Users/{id}` با یک عملیات `replace userName`، با مسیر
  یا بدون مسیر، برای ایمیل‌های ASCII پشتیبانی‌شده در Rust اجرا می‌شود.
  Rust ممیزی را
  ثبت می‌کند و کش‌ها را پاک می‌کند. برای ایمیل عمومی هر دو فیلد را
  تغییر می‌دهد و دو اعلان را به ترتیب Django می‌فرستد. برای ایمیل خصوصی،
  نشانی نمایشی حفظ می‌شود و فقط کاربران فعال مجاز اعلان ایمیل دریافت
  می‌کنند. ایمیل تکراری،
  سیاست ناشناختهٔ دسترسی به پروفایل و ترکیب‌های پشتیبانی‌نشدهٔ PATCH به Django واگذار
  می‌شوند.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-delivery-email-changes)
- برای حساب غیرفعال، PATCH می‌تواند نام و ایمیل را در هر دو ترتیب
  تغییر دهد. ترتیب عملیات یا کلیدهای درخواست حفظ می‌شود.
- با فعال‌بودن گزینهٔ مربوط، PATCH می‌تواند ایمیل و وضعیت حساب را در
  یک تراکنش تغییر دهد. هر اعلان بر اساس وضعیت حساب در همان مرحله
  فرستاده می‌شود.
- با هر سه گزینهٔ نوشتن، PATCH نام، ایمیل و وضعیت حساب را در یک
  تراکنش تغییر می‌دهد. تغییر نام پیش از فعال‌سازی یا پس از غیرفعال‌سازی
  اجرا می‌شود.
- `PUT /scim/v2/Users/{id}` نیز با همان گزینه تغییر `userName` را
  می‌پذیرد. با فعال‌بودن گزینه‌های مربوط، تغییر نام، ایمیل و وضعیت حساب
  به همین ترتیب در یک تراکنش اجرا می‌شوند.
  سند کامل کاربر با نقش فعلی نیز پذیرفته می‌شود. PATCH می‌تواند نقش
  فعلی را همراه تغییر دیگری بفرستد. تغییر نقش به Django واگذار می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-delivery-email-changes)
- Rust فهرست مجاز دامنه و زیردامنه را از PostgreSQL می‌خواند. برای
  سازمان‌هایی که دامنهٔ موقت را رد می‌کنند، Rust می‌تواند فهرست صادرشده
  از Django را با همان استثناها به کار ببرد. موارد ردشده به Django
  واگذار می‌شوند تا پاسخ استاندارد SCIM برگردد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-delivery-email-changes)
- در سازمان‌هایی که دسترسی کامل به پروفایل‌ها برای اعضاست، اعلان ایمیل
  عمومی به مهمان‌های دارای کانال یا پیام مستقیم گروهی مشترک هم می‌رسد.
  اعلان ایمیل تحویل فقط به کاربران فعال مجاز می‌رسد و اعلان ایمیل عمومی
  خود حساب غیرفعال را هم شامل می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-delivery-email-changes)
- با صدور سیاست اعلان تصویر، Rust اعلان Gravatar یا تصویر پیش‌فرض را
  میان اعلان ایمیل تحویل و اعلان ایمیل عمومی منتشر می‌کند. اندازه‌های
  عادی و متوسط و نسخهٔ تصویر با Django یکسان‌اند.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-delivery-email-changes)

## فعال‌سازی دوبارهٔ حساب SCIM

- Rust درخواست `PATCH` با یک عملیات `replace active` و مقدار بولی
  `true` را برای حساب‌های انسانی واجد شرایط اجرا می‌کند. وضعیت حساب و
  عضویت کانال‌ها، تعداد مشترکان، ممیزی بدون عامل و اعلان‌ها با Django
  تطبیق داده شدند. کانال خصوصی، گروه ناشناس و استقرار دارای صورتحساب
  یا گذرگاه اعلان از مسیر Django استفاده می‌کنند.
- پنج حالت مرجع روی HTTP مستقیم و TLS بررسی شدند. نبود مسیر اعلان
  وضعیت حساب، اشتراک‌ها، شمار مشترکان و ممیزی را برگرداند. میانهٔ
  اجرای Django درون فرایند ۵۱٫۹۵۰ و Rust روی HTTP محلی ۳۴٫۲۳۱ و
  روی TLS محلی ۳۹٫۷۹۱ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-user-reactivation)

## صفحات عمومی مستندات

- Rust درخواست‌های ناشناس `GET` و `HEAD` به `/api/`، `/policies/` و
  کاتالوگ ادغام و دسته‌های آن را با خروجی همان استقرار Django پاسخ
  می‌دهد. سازمان فعلی در PostgreSQL بررسی می‌شود. نشست مرورگر، پارامتر
  پرس‌وجو و گونه‌های زبانی یا مرورگری خارج از خروجی از Django می‌گذرند.
- ۲۲۸ پاسخ مرجع برای انگلیسی و فرانسوی با و بدون User-Agent، هم از
  HTTP مستقیم و هم از nginx روی TLS، از نظر بدنه و هدر برابر بودند.
  میانهٔ کاتالوگ در Django درون فرایند ۹٫۰۶۷، در Rust با HTTP محلی
  ۰٫۸۲۷ و از nginx روی TLS محلی ۶٫۵۹۴ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-anonymous-documentation-pages)
- مسیرهای ادغام دارای پیشوند زبان از خروجی همان زبان برای کاتالوگ،
  دسته‌ها و مقاله‌های منتخب استفاده می‌کنند. زبان نشانی بر هدر زبان
  اولویت دارد. فعال‌سازی این مسیرها includeهای جداگانهٔ nginx دارد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-localized-integration-pages)

## غیرفعال‌سازی حساب SCIM

- Rust درخواست `PATCH` با یک عملیات `replace active` و مقدار بولی
  `false` را برای حساب واجد شرایط اجرا می‌کند. حالت حساب و اشتراک‌ها،
  ممیزی، نشست، دعوت، ایمیل زمان‌بندی‌شده و اعلان‌ها بررسی شدند.
- بازپخش روی HTTP و TLS گذشت. نبود مسیر اعلان، نوشتن‌ها را قبل از
  تغییر کش و نشست برگرداند. میانه در Django درون فرایند ۵۹٫۲۶۵، در Rust
  روی HTTP محلی ۴۴٫۶۷۵ و روی TLS محلی ۷۱٫۳۹۵ میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-user-deactivation)

## تغییر نقش حساب در SCIM

- Rust در `PATCH /scim/v2/Users/{id}` یک عملیات مستقل `replace role`
  را برای حساب واجد شرایط اجرا می‌کند. `PUT` نیز می‌تواند نقش را با
  حفظ نام، ایمیل تحویل و وضعیت فعال‌بودن حساب تغییر دهد.
- برای حساب فعال، Rust پیام خصوصی بات اعلان را در تراکنش تغییر نقش
  ذخیره می‌کند. اعلان نقش، پیام و عضویت گروه‌ها به ترتیب ارسال
  می‌شوند و تغییر پشتیبانی‌شدهٔ دسترسی کانال عمومی پس از آن‌ها می‌آید.
  نام نقش‌ها از زبان درخواست و قالب پیام از زبان پروفایل گرفته می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-role-changes-for-active-accounts)
- با گزینهٔ اعلان تغییر نام، Rust پیام تغییر نام حساب فعال را هم
  در همان تراکنش می‌نویسد. با فعال‌بودن هر دو گزینه، تغییر نام و نقش
  در یک درخواست در ترتیب PUT یا PATCH اعمال می‌شوند.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-scim-notices-for-active-account-renames)
- هر درخواست می‌تواند با تنظیم نویسنده‌های مربوط، ایمیل تحویل و وضعیت
  فعال حساب را نیز در همان تراکنش تغییر دهد. پیام خصوصیِ نام یا نقش با
  توجه به وضعیت حساب در لحظهٔ همان تغییر ثبت می‌شود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-combined-scim-user-updates)

## پاسخ ۵۰۱ مسیرهای تعریف‌شدهٔ SCIM

- Rust پاسخ خالی ۵۰۱ را پس از تطبیق توکن و هویت فعلی سازمان برای
  `Groups/.search`، `Me`، `ServiceProviderConfig`، `ResourceTypes`،
  `Schemas` و `Bulk` می‌فرستد. هر ۵۶ پاسخ مرجع برای هفت روش روی HTTP
  مستقیم و TLS برابر بودند. واگذاری با توکن نامعتبر، کوکی یا سازمان
  غیرفعال روش، نشانی و بدنهٔ درخواست را حفظ کرد.
- همین پاسخ روی ریشهٔ `/scim/v2/` و جست‌وجوی سراسری `/scim/v2/.search`
  نیز با includeهای جداگانهٔ ۵۰۱ سرو می‌شود.
- میانهٔ ۲۰ بازپخش برای کلاینت Django درون فرایند ۵٫۹۹۱، برای Rust
  روی HTTP محلی ۱٫۴۷۰ و روی TLS محلی از طریق nginx برابر ۱۲٫۳۶۹
  میلی‌ثانیه بود.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-explicit-scim-501-responses)

## ثبت پذیرش شرایط استفاده

- `POST /accounts/accept_terms/` با نشست مرورگر، CSRF و اعتبارسنجی
  Django اجرا می‌شود. در حالت اختیاری، Rust نسخه و ممیزی را در همان
  تراکنش PostgreSQL می‌نویسد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-terms-of-service-consent-writes)

## تونل Sentry مرورگر

- `POST /error_tracing` در استقرار دارای DSN از Django مقصد را اعتبارسنجی
  می‌کند. بازنویسی IP در پاکت‌های معمول به‌صورت اختیاری در Rust اجرا
  می‌شود و Django درخواست خروجی را می‌فرستد.
  [روش فعال‌سازی مرحله‌ای](README.md#stage-sentry-envelope-rewriting)

## حفظ هویت ancestorها در checkpoint — ۲۰۲۶-۱۱-۲۱

- `27c615d986` تاریخچهٔ محدودِ فهرست‌های بازنشستهٔ ancestor را به
  preflight و به‌روزرسانی aliasهای زنده را به committer اضافه می‌کند.
  حالت معمول planner تغییر نمی‌کند و فراخوانی قدیمی بدون history سازگار است.
- چهار تست Python و سه تست Rust تازه؛ ۱۴ تست متمرکز، ۳۳۴ تست در هر
  حالت، library و integrationهای منتخب Rust، Clippy و lint موفق‌اند.
  ۱۲۱٬۰۸۰ زنجیره شامل ۱۰۱٬۲۱۶ پذیرفته‌شده و ۲۹۶٬۸۶۸ وضعیت بدون اختلاف
  بودند؛ دو mutant رد شدند. دانلود package و وابستگی تازه صفر است.
- هنوز اتصال به renderer واقعی، هویت متن immutable و guard تغییرات
  callback باقی است. HTTP مستقل همان ۲۸/۱۷۱ OpenAPI و ۲۸/۱۹۰ وب و
  بازنشستگی Python صفر است.
  [قرارداد](README.md#apply-cumulative-inline-checkpoints-to-python-objects)
  [شواهد و گام بعد](MIGRATION_HANDOFF.md)
