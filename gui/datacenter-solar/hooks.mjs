// map the page's absolute module paths ('/datacenter-*.js?v=…') onto ./site, so the SERVED files are what get tested
export async function resolve(specifier, context, next) {
  if (specifier.startsWith('/datacenter-')) return next(new URL('./site/' + specifier.slice(1).split('?')[0], import.meta.url).href, context);
  return next(specifier, context);
}
