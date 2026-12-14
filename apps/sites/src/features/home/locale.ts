// Home copy from decentraland/sites at dd905b2a98d3450d73c8f8c562881ad45ff3c83c.
import type { SitesLocale } from "@dcl/one-ui";

const en = {
  hero: {
    title: "Close the Feed. Come Hang Out.",
    mobileTitle: "Hang Out From Anywhere",
    subtitle: "Decentraland now on mobile.",
    imageAlt: "Friends exploring Decentraland",
  },
  hangOut: "Come Hang Out",
  hangOutNow: "HANG OUT NOW",
  vibe: "Catch the Vibe",
  rituals: {
    title: "Your Weekly Rituals",
    "career-mondays": "Career Mondays",
    "takeover-tuesdays": "Takeover Tuesdays",
    "watch-party": "Watch Party Wednesdays",
  },
  whatsOn: {
    title: "Jump Into What's Happening",
    live: "Live",
    view_all: "View All",
    by: "by",
    jumpIn: "Jump in",
    started: "Started {elapsed}",
    startedNow: "Just started",
    attendees: "Event attendees",
    copyLink: "Copy event link",
    copied: "Copied",
    copyFailed: "Could not copy the event link",
  },
  media: {
    play: "Play",
    pause: "Pause",
    mute: "Mute",
    unmute: "Unmute",
    seek: "Seek video",
    loading: "Loading video",
  },
  slides: {
    previous: "Previous slide",
    next: "Next slide",
    goTo: "Go to slide",
    position: "Slide {current} of {total}",
  },
  download: {
    forPlatform: "DOWNLOAD FOR",
    onStore: "DOWNLOAD ON",
    total: "Total Downloads: {downloads}",
  },
};

type HomeCopy = typeof en;

export const homeCopy = {
  en,
  es: {
    hero: {
      title: "Dejá de mirar. Vení a pasarla bien.",
      mobileTitle: "Pasala bien desde donde estés",
      subtitle: "Decentraland ya está en celulares.",
      imageAlt: "Amigos explorando Decentraland",
    },
    hangOut: "Vení a divertirte",
    hangOutNow: "SUMATE AHORA",
    vibe: "Así se vive adentro",
    rituals: {
      title: "Tus Rituales de la Semana",
      "career-mondays": "Lunes de Carreras",
      "takeover-tuesdays": "Martes de Takeover",
      "watch-party": "Miércoles de Cine",
    },
    whatsOn: {
      title: "Mirá lo que está pasando",
      live: "En vivo",
      view_all: "Ver todo",
      by: "por",
      jumpIn: "Entrar",
      started: "Empezó {elapsed}",
      startedNow: "Acaba de empezar",
      attendees: "Asistentes al evento",
      copyLink: "Copiar enlace del evento",
      copied: "Copiado",
      copyFailed: "No se pudo copiar el enlace",
    },
    media: {
      play: "Reproducir",
      pause: "Pausar",
      mute: "Silenciar",
      unmute: "Activar sonido",
      seek: "Buscar en el video",
      loading: "Cargando video",
    },
    slides: {
      previous: "Diapositiva anterior",
      next: "Diapositiva siguiente",
      goTo: "Ir a la diapositiva",
      position: "Diapositiva {current} de {total}",
    },
    download: {
      forPlatform: "DOWNLOAD FOR",
      onStore: "DESCARGÁ EN",
      total: "Descargas totales: {downloads}",
    },
  },
  fr: {
    hero: {
      title: "Fermez le Feed. Venez traîner.",
      mobileTitle: "Retrouvez-vous de N'importe Où",
      subtitle: "Decentraland maintenant sur mobile.",
      imageAlt: "Des amis explorent Decentraland",
    },
    hangOut: "Venez traîner",
    hangOutNow: "TRAÎNEZ MAINTENANT",
    vibe: "Ressentez l'Ambiance",
    rituals: {
      title: "Vos Rituels Hebdomadaires",
      "career-mondays": "Lundis Carrière",
      "takeover-tuesdays": "Mardis Takeover",
      "watch-party": "Mercredis Watch Party",
    },
    whatsOn: {
      title: "Plongez dans ce qui se passe",
      live: "En direct",
      view_all: "Voir tout",
      by: "par",
      jumpIn: "Rejoindre",
      started: "A commencé {elapsed}",
      startedNow: "Vient de commencer",
      attendees: "Participants à l’événement",
      copyLink: "Copier le lien de l’événement",
      copied: "Copié",
      copyFailed: "Impossible de copier le lien",
    },
    media: {
      play: "Lire",
      pause: "Mettre en pause",
      mute: "Couper le son",
      unmute: "Activer le son",
      seek: "Parcourir la vidéo",
      loading: "Chargement de la vidéo",
    },
    slides: {
      previous: "Diapositive précédente",
      next: "Diapositive suivante",
      goTo: "Aller à la diapositive",
      position: "Diapositive {current} sur {total}",
    },
    download: {
      forPlatform: "DOWNLOAD FOR",
      onStore: "TÉLÉCHARGER SUR",
      total: "Téléchargements totaux : {downloads}",
    },
  },
  zh: {
    hero: {
      title: "关掉信息流，来一起玩。",
      mobileTitle: "随时随地 一起玩",
      subtitle: "Decentraland 现已登录移动端。",
      imageAlt: "好友探索 Decentraland",
    },
    hangOut: "来一起玩",
    hangOutNow: "立即加入",
    vibe: "感受氛围",
    rituals: {
      title: "每周活动",
      "career-mondays": "职业星期一",
      "takeover-tuesdays": "接管星期二",
      "watch-party": "观影星期三",
    },
    whatsOn: {
      title: "进入正在发生的事",
      live: "直播",
      view_all: "查看全部",
      by: "作者",
      jumpIn: "进入",
      started: "{elapsed}开始",
      startedNow: "刚刚开始",
      attendees: "活动参与者",
      copyLink: "复制活动链接",
      copied: "已复制",
      copyFailed: "无法复制链接",
    },
    media: {
      play: "播放",
      pause: "暂停",
      mute: "静音",
      unmute: "取消静音",
      seek: "调整视频进度",
      loading: "正在加载视频",
    },
    slides: {
      previous: "上一张",
      next: "下一张",
      goTo: "前往幻灯片",
      position: "第 {current} 张，共 {total} 张",
    },
    download: {
      forPlatform: "DOWNLOAD FOR",
      onStore: "下载平台：",
      total: "总下载量：{downloads}",
    },
  },
  ko: {
    hero: {
      title: "피드를 끄세요. 함께 어울려요.",
      mobileTitle: "어디서나 어울리세요",
      subtitle: "Decentraland가 모바일에서도.",
      imageAlt: "Decentraland를 탐험하는 친구들",
    },
    hangOut: "함께 어울려요",
    hangOutNow: "지금 어울리기",
    vibe: "분위기를 느껴보세요",
    rituals: {
      title: "주간 활동",
      "career-mondays": "커리어 먼데이",
      "takeover-tuesdays": "테이크오버 튜즈데이",
      "watch-party": "워치 파티 웬즈데이",
    },
    whatsOn: {
      title: "지금 일어나고 있는 일에 뛰어들기",
      live: "라이브",
      view_all: "모두 보기",
      by: "제작자",
      jumpIn: "입장",
      started: "{elapsed} 시작",
      startedNow: "방금 시작",
      attendees: "이벤트 참가자",
      copyLink: "이벤트 링크 복사",
      copied: "복사됨",
      copyFailed: "링크를 복사할 수 없습니다",
    },
    media: {
      play: "재생",
      pause: "일시정지",
      mute: "음소거",
      unmute: "음소거 해제",
      seek: "동영상 탐색",
      loading: "동영상 로딩 중",
    },
    slides: {
      previous: "이전 슬라이드",
      next: "다음 슬라이드",
      goTo: "슬라이드로 이동",
      position: "슬라이드 {current}/{total}",
    },
    download: {
      forPlatform: "DOWNLOAD FOR",
      onStore: "다운로드 스토어:",
      total: "총 다운로드: {downloads}",
    },
  },
  ja: {
    hero: {
      title: "フィードを閉じて。一緒に遊ぼう。",
      mobileTitle: "どこからでも遊べる",
      subtitle: "Decentralandがモバイルに対応。",
      imageAlt: "Decentraland を探索する仲間たち",
    },
    hangOut: "一緒に遊ぼう",
    hangOutNow: "今すぐ参加",
    vibe: "雰囲気を感じよう",
    rituals: {
      title: "ウィークリーアクティビティ",
      "career-mondays": "キャリアマンデー",
      "takeover-tuesdays": "テイクオーバーチューズデー",
      "watch-party": "ウォッチパーティーウェンズデー",
    },
    whatsOn: {
      title: "今起きていることに飛び込もう",
      live: "ライブ",
      view_all: "すべて見る",
      by: "作成者",
      jumpIn: "参加する",
      started: "{elapsed}に開始",
      startedNow: "開始したばかり",
      attendees: "イベント参加者",
      copyLink: "イベントのリンクをコピー",
      copied: "コピーしました",
      copyFailed: "リンクをコピーできませんでした",
    },
    media: {
      play: "再生",
      pause: "一時停止",
      mute: "ミュート",
      unmute: "ミュート解除",
      seek: "動画の再生位置",
      loading: "動画を読み込み中",
    },
    slides: {
      previous: "前のスライド",
      next: "次のスライド",
      goTo: "スライドへ移動",
      position: "全 {total} 枚中 {current} 枚目",
    },
    download: {
      forPlatform: "DOWNLOAD FOR",
      onStore: "ダウンロード先：",
      total: "総ダウンロード数：{downloads}",
    },
  },
} satisfies Record<SitesLocale, HomeCopy>;

export function formatHomeStarted(locale: SitesLocale, minutes: number): string {
  const { started, startedNow } = homeCopy[locale].whatsOn;
  if (minutes === 0) return startedNow;
  const relative = new Intl.RelativeTimeFormat(locale, { style: "short" });
  let elapsed: string;
  if (minutes >= 1_440) elapsed = relative.format(-Math.floor(minutes / 1_440), "day");
  else if (minutes >= 60) elapsed = relative.format(-Math.floor(minutes / 60), "hour");
  else elapsed = relative.format(-minutes, "minute");
  return started.replace("{elapsed}", elapsed);
}

export function homeLiveActivity(locale: SitesLocale) {
  const { attendees, copyLink, copied, copyFailed } = homeCopy[locale].whatsOn;
  return {
    attendees,
    copyLink: (title: string) => `${copyLink}: ${title}`,
    copied,
    copyFailed,
  };
}
