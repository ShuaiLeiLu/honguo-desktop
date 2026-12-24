/**
 * 搜索结果的标题归一化与相关性排序。
 * 全角/半角、空格和标点不影响匹配（例如“言出法随，诸天万界”与“言出法随 诸天万界”）。
 */
export function normalizeSearchText(value) {
  return String(value ?? '')
    .normalize('NFKC')
    .toLowerCase()
    .replace(/[\s\p{P}\p{S}]+/gu, '');
}

const EN_INTEGER_FORMAT = new Intl.NumberFormat('en-US', { maximumFractionDigits: 0 });
const EN_COMPACT_FORMAT = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });

function formatEnglishCount(value) {
  const rounded = Math.round(value);
  return rounded < 10_000 ? EN_INTEGER_FORMAT.format(rounded) : EN_COMPACT_FORMAT.format(rounded);
}

export function formatSearchRating(value, language = 'zh-CN') {
  if (value == null || value === '') return '';
  const match = String(value).trim().match(/^(\d+(?:\.\d+)?)\s*分?$/);
  if (!match) return '';
  const num = Number(match[1]);
  if (!Number.isFinite(num) || num <= 0 || num > 10) return '';
  return language === 'en' ? `${num.toFixed(1)}/10` : `${num.toFixed(1)}分`;
}

export function formatSearchHeat(item, language = 'zh-CN') {
  if (!item || typeof item !== 'object') return '';
  const direct = typeof item.heat === 'string' ? item.heat.trim() : '';
  if (direct) {
    if (language !== 'en') return direct;
    const match = direct.match(/^(\d+(?:\.\d+)?)\s*(万|亿)?\s*(热度|赞|收藏)?$/);
    if (match) {
      const amount = Number(match[1]) * (match[2] === '亿' ? 1e8 : match[2] === '万' ? 1e4 : 1);
      if (Number.isFinite(amount) && amount > 0) {
        const formatted = formatEnglishCount(amount);
        if (match[3] === '赞') return `${formatted} ${Math.round(amount) === 1 ? 'like' : 'likes'}`;
        if (match[3] === '收藏') return `${formatted} ${Math.round(amount) === 1 ? 'favorite' : 'favorites'}`;
        if (match[3] === '热度') return `${formatted} heat`;
        return formatted;
      }
    }
    return direct;
  }
  const likes = Number(item.like_count);
  if (Number.isFinite(likes) && likes > 0) {
    if (language === 'en') return `${formatEnglishCount(likes)} ${Math.round(likes) === 1 ? 'like' : 'likes'}`;
    if (likes >= 1e8) return `${(likes / 1e8).toFixed(1).replace(/\.0$/, '')}亿赞`;
    if (likes >= 1e4) return `${(likes / 1e4).toFixed(1).replace(/\.0$/, '')}万赞`;
    return `${Math.round(likes)}赞`;
  }
  const favs = Number(item.favorite_count);
  if (Number.isFinite(favs) && favs > 0) {
    if (language === 'en') return `${formatEnglishCount(favs)} ${Math.round(favs) === 1 ? 'favorite' : 'favorites'}`;
    if (favs >= 1e8) return `${(favs / 1e8).toFixed(1).replace(/\.0$/, '')}亿收藏`;
    if (favs >= 1e4) return `${(favs / 1e4).toFixed(1).replace(/\.0$/, '')}万收藏`;
    return `${Math.round(favs)}收藏`;
  }
  return '';
}

export function rankSearchResults(results, keyword) {
  const query = normalizeSearchText(keyword), seen = new Set();
  return (Array.isArray(results) ? results : []).filter(item => {
    const key = `${item?.source}:${item?.series_id}`;
    if (!item?.series_id || !item?.series_title || seen.has(key)) return false;
    seen.add(key); return true;
  }).map(item => {
    const title = normalizeSearchText(item.series_title);
    const description = normalizeSearchText(item.series_intro || item.description || '');
    const titleMatch = !!query && title.includes(query);
    // App 上新补搜支持“用户多打了季数/后缀”的反向匹配；这类结果仍算标题命中，
    // 不能因为标题比搜索词短就被排到“其他结果”里。
    const reverseMatch = item.new_release === true && title.length >= 2 && !!query && query.includes(title);
    const contentMatch = !!query && description.includes(query);
    return { ...item, contentMatch,
      relevance: title === query ? 0 : titleMatch ? 1 : reverseMatch ? 1 : contentMatch ? 2 : 3 };
  }).sort((a, b) => a.relevance - b.relevance || (a.fuzzy === b.fuzzy ? 0 : a.fuzzy ? -1 : 1));
}
