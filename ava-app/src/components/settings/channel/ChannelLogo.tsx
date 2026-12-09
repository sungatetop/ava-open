/** 渠道品牌 logo：按渠道名渲染 public/channel-logos/ 下的品牌图标。 */
const LOGO_MAP: Record<string, { src: string; alt: string }> = {
  wechat: { src: "/channel-logos/weixin.svg", alt: "微信" },
  dingtalk: { src: "/channel-logos/dingtalk.svg", alt: "钉钉" },
  feishu: { src: "/channel-logos/lark.svg", alt: "飞书" },
};

export function ChannelLogo({ channel, size = 18 }: { channel: string; size?: number }) {
  const logo = LOGO_MAP[channel];
  if (!logo) return null;
  return <img src={logo.src} alt={logo.alt} width={size} height={size} className="object-contain" />;
}
