# Where the camera addresses come from

The stream addresses, control ports and speaker addresses in
`static/camera-brands.json` were checked against these pages on 25 December
2026. Makers' own pages came first; then programs that talk to cameras
themselves (Frigate, go2rtc, Scrypted, ZoneMinder); then published lists and
forums. Several pages can't be opened from the development sessions and were
read only as a search engine shows them.

**No address was tried on a real camera.** The entries that rest on one
source, or on a similar model, are in `TECH-DEBT.md` (CP-1). When someone
reports that an entry is wrong, the log says what the camera answered.

## The maker's own pages

| Brand | Pages |
|---|---|
| Reolink | [RTSP](https://support.reolink.com/articles/900000630706-Introduction-to-RTSP/), [RTMP](https://support.reolink.com/articles/23528840063769-Introduction-to-Real-Time-Messaging-Protocol-RTMP/), [kinds of streams (forum)](https://community.reolink.com/topic/1559/type-of-rtsp-streams/3?lang=en-US) |
| TP-Link Tapo, VIGI, Omada | Tapo cameras: [1](https://www.tp-link.com/support/faq/4465/), [2](https://tp-link.com/support/faq/2680), [recorders](https://www.tp-link.com/us/support/faq/4677/), [VIGI recorders and their speakers](https://www.tp-link.com/us/support/faq/5223/), [VIGI and Omada cameras](https://www.omadanetworks.com/us/support/faq/4201/), [Omada with other recorders](https://support.omadanetworks.com/us/document/44983/) |
| Mercusys | [RTSP and ONVIF](https://www.mercusys.com/en/faq-1168/) |
| Hikvision | [RTSP addresses](https://enpinfo.hikvision.com/unzip/20201110210551_77443_doc/GUID-515FF2B5-5E01-4F03-8B81-4CA5BD621965.html) |
| Foscam | [RTSP](https://www.foscam.com/faqs/view.html?id=81), [C1 manual](https://www.manualslib.com/manual/1030693/Foscam-C1.html?page=45) |
| Hanwha / Samsung Wisenet | [RTSP addresses](https://support.hanwhavision.com/hc/en-001/articles/47257361792659-What-are-the-RTSP-URLs-of-Hanwha-Devices), [more](https://support.hanwhavision.com/hc/en-001/articles/47256874514195), [Europe](https://support.hanwhavision.eu/hc/en-gb/articles/4414178841746-RTSP-URLs) |
| Bosch | [RTSP](https://knowledge.keenfinity-group.com/video-systems/article/how-is-rtsp-usage-supported-with-bosch-vip-devices) |
| Panasonic / i-PRO | [command interface](https://i-pro.com/products_and_solutions/sites/default/files/2025-10/Command%20interface%20iPRO_H.265models_ver1.14.pdf) |
| EZVIZ | [C6N as a webcam](https://support.ezviz.com/faq/article/How-to-set-up-C6N-TY1-TY2-as-a-webcam) |
| INSTAR | [ONVIF](https://wiki.instar.com/en/Web_User_Interface/1080p_Series/Network/ONVIF/), [WQHD streams](https://wiki.instar.com/en/Indoor_Cameras/IN-8403_WQHD/Video_Streaming) |
| Sonoff | [CAM-PT2 with Home Assistant](https://sonoff.tech/en-hu/blogs/news/how-to-integrate-sonoff-cam-pt2-into-home-assistant) |
| Wansview | [W3 manual](https://www.manualslib.com/manual/1375526/Wansview-W3.html?page=51), [Q5 manual](https://www.manualslib.com/manual/2199955/Wansview-Q5.html?page=15) |
| Yoosee | [1080p camera manual](https://manualshive.com/en/manual/yoosee/smart-1080p/912268?page=13) |
| Uniview | guides for its cameras and recorders on [uniview.com](https://www.uniview.com) |
| Sunell | [for recorders](https://www.sunellsecurity.com/resources/file/RTSP%20URL%20for%20NVR-DVR.pdf) |
| OpenEye | [list of RTSP addresses](https://answers.openeye.net/Troubleshooting/Frequently_Asked_Questions/Cameras/List_of_RTSP_URLs) |
| Arecont Vision | [RTSP streams](https://support.arecontvision.com/hc/en-us/articles/28308847878547-How-to-connect-to-RTSP-streams-on-Arecont-cameras), [in OpenEye](https://answers.openeye.net/Install/Hardware_and_OS/Cameras/Third_Party_Cameras/Arecont/Adding_Arecont_Cameras) |
| Speco | [a camera's stream](https://info.specotech.com/rtsp-stream-directly-from-an-ip-camera), [Aiphone in its recorder](https://info.specotech.com/how-to-set-up-the-ai-phone-rtsp-feed-in-speco-recorder) |
| Akuvox | [monitor and image](https://knowledge.akuvox.com/docs/monitor-and-image-4) |
| 2N | [VLC](https://www.2n.com/en-GB/faqs/vlc-media-player-watch-and-record-video-from-2n-ip-intercom-kA0Rn000000u48zKAA), [streaming](https://wiki.2n.com/hip/conf/latest/en/5-konfigurace-interkomu/5-4-sluzby/5-4-2-streamovani) |
| PTZOptics | [RTSP](https://docs.ptzoptics.com/articles/miscellaneous/misc-cameras/how-to-access-the-rtsp-feed-from-a-ptzoptics-camera), [streaming](https://docs.ptzoptics.com/docs/cameras/rise/streaming) |
| Tenda | [RTSP](https://www.tendacn.com/eg/faq/2003692), [the same](https://www.tendacn.com/id/faq/2003692) |
| D-Link | [ONVIF of the newer cameras](https://dlink.com/en/support/faq/cameras-and-surveillance/dcs-series/onvif-support-for-new-mydlink-cameras) |
| Synology | [BC500](https://www.synology.com/en-us/store/BC500) (names no address) |

## Programs that talk to cameras themselves

* [Frigate: camera specific settings](https://docs.frigate.video/configuration/camera_specific/)
* go2rtc: [the program](https://github.com/AlexxIT/go2rtc), [Hikvision's speaker](https://go2rtc.org/internal/isapi/), [RTSP and two-way audio](https://raw.githubusercontent.com/AlexxIT/go2rtc/HEAD/internal/rtsp/README.md), [issue 1860](https://github.com/AlexxIT/go2rtc/issues/1860)
* [Scrypted: preparing a camera](https://docs.scrypted.app/camera-preparation)
* [Shinobi: two-way audio](https://docs.shinobi.video/monitors/two-way-audio)
* ZoneMinder: [VStarcam CS662](https://wiki.zoneminder.com/Vstarcam_CS662), [GeoVision](https://wiki.zoneminder.com/Geovision), [D-Link](https://forums.zoneminder.com/viewtopic.php?p=132251)
* [Home Assistant: EZVIZ](https://www.home-assistant.io/integrations/ezviz/)
* [Homebridge: Eufy streaming settings](https://github.com/homebridge-eufy-security/plugin/wiki/Streaming-Settings)

## How cameras answer without a login (`signs` in the table)

Read in published answers of such cameras; not tried on the cameras themselves.

* [IPCameraScanner](https://uithub.com/andy521/IPCameraScanner), [RTSP sign-in of many cameras](https://yurichev.com/blog/RTSP_auth/), nmap's service list (facts only)
* [Axis](https://developer.axis.com/video-streaming-and-recording/video-streaming/how-to-guides/rtsp/); Reolink: [go2rtc 331](https://github.com/AlexxIT/go2rtc/issues/331), [Monocle forum](https://forum.monoclecam.com/topic/1133/reolink-e1-outdoor-401-unauthorized); Tapo: [Scrypted 327](https://github.com/koush/scrypted/issues/327); Hikvision: [Media3 357](https://github.com/androidx/media/issues/357), [ExoPlayer 9800](https://github.com/google/ExoPlayer/issues/9800); [VIVOTEK](https://live-devel.live555.narkive.com/72EOarGA/vivatek-digest-authentication)

## Published lists

* iSpyConnect: [Hikvision](https://www.ispyconnect.com/camera/hikvision), [Avigilon](https://www.ispyconnect.com/camera/avigilon), [TVT](https://www.ispyconnect.com/camera/tvt), [DoorBird](https://www.ispyconnect.com/camera/doorbird), [Tenda](https://www.ispyconnect.com/camera/tenda), [GeoVision](https://www.ispyconnect.com/camera/geovision), [YCC365](https://www.ispyconnect.com/camera/ycc365-plus), [Tiandy](https://www.ispyconnect.com/camera/tiandy)
* SmartRTSP: [table](https://www.smartrtsp.com/guides/ip-camera-rtsp-url-table), [Grandstream](https://www.smartrtsp.com/cameras/grandstream), [Eufy](https://www.smartrtsp.com/cameras/eufy), [Tiandy](https://www.smartrtsp.com/cameras/tiandy)
* [SCW: addresses of nearly every maker](https://www.getscw.com/decoding/rtsp)
* [AvertX: addresses of other makers](https://www.avertx.com/faqs/list-of-thirdparty-camera-rtsp-urls/)
* [EIZO, for i-PRO](https://www.eizoglobal.com/support/db/faq/231?page=1)
* [Camlytics: YCC365](https://camlytics.com/camera/ycc365)

## Forums and reports, by brand

* No-name cameras: [CamHi / SV3C](https://www.ipcamtalk.com/posts/811176), [XMeye (Xiongmai): its control port, in a security report](https://luismirandaacebedo.github.io/CVE-2025-65857), [V380](https://community.home-assistant.io/t/v380s-camera/50446), [VStarcam C29S](https://community.netcamstudio.com/t/help-connecting-vstarcam-c29s/2738), [Yoosee](https://community.home-assistant.io/t/cant-ptz-control-yoosee-ip-camera/288069), [YCC365](https://www.ipcamtalk.com/threads/ycc365-plus.38903), [Tuya](https://anjielo.com/en-ie/blogs/news/how-to-connect-a-tuya-smart-camera-to-an-anjielo-video-doorbell-via-home-assistant)
* [Zosi](https://ipcamtalk.com/posts/758045), [Swann](https://community.home-assistant.io/t/swann-dvr-cctv-systems-and-ha/239349?page=3), [Tenda CP3](https://community.home-assistant.io/t/linking-tenda-cp3-camera/483050), [D-Link DCS-8000LHV2](https://community.home-assistant.io/t/d-link-dcs-8000lhv2-integration/232283), [Aqara G5 Pro](https://smarthomescene.com/reviews/aqara-g5-pro-camera-review-and-frigate-setup), [Hikvision doorbells' speaker](https://community.home-assistant.io/t/hikvision-doorbell-2-way-audio-stream/963528), [DoorBird in Avycon's recorders](https://avycon.freshdesk.com/support/solutions/articles/36000296102-doorbird-integration-with-avycon-recorders), [Panasonic (in Japanese)](https://kinoshita-hidetoshi.github.io/Programing-Items/cpp_vs/connect_camera/connect_with_rtsp.html)
