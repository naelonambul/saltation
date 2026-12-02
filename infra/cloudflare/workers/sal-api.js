export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === "/internal" || url.pathname.startsWith("/internal/")) {
      return new Response(null, { status: 404 });
    }
    url.protocol = "http:";
    url.hostname = "127.0.0.1";
    url.port = "50081";
    const headers = new Headers(request.headers);
    headers.delete("CF-Connecting-IP");
    headers.delete("CF-IPCountry");
    const ip = request.cf && request.headers.get("CF-Connecting-IP");
    if (ip) headers.set("CF-Connecting-IP", ip);
    const country = request.cf?.country;
    if (country) headers.set("CF-IPCountry", country);
    return env.SAL_API.fetch(
      new Request(url.toString(), {
        method: request.method,
        headers,
        body: request.body,
        redirect: "manual",
      })
    );
  },
};
