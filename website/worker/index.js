const K = '\x1b[38;2;76;126;255m';
const B = '\x1b[1m';
const D = '\x1b[2m';
const X = '\x1b[0m';

const LATEST_MANIFEST_UPSTREAM =
  'https://github.com/thinksmart-systems/alan/releases/latest/download/latest.json';
const BETA_MANIFEST_UPSTREAM =
  'https://github.com/thinksmart-systems/alan/releases/download/beta/latest.json';
const RELEASES_URL = 'https://github.com/thinksmart-systems/alan/releases';

const BRAILLE_MASCOT = "                   \u001b[38;2;120;156;235m\u285c\u001b[0m\u001b[38;2;214;212;204m\u2809\u001b[0m\u001b[38;2;120;156;235m\u28a3\u001b[0m         \u001b[38;2;214;212;204m\u2880\u001b[0m\u001b[38;2;120;156;235m\u2824\u2892\u28c9\u28a2\u001b[0m\n                  \u001b[38;2;120;156;235m\u28b0\u28b7\u28c2\u28c4\u28a3\u001b[0m      \u001b[38;2;214;212;204m\u2880\u001b[0m\u001b[38;2;120;156;235m\u2894\u2881\u28fe\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2847\u2847\u001b[0m\n                  \u001b[38;2;120;156;235m\u2808\u284e\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28f7\u001b[0m\u001b[38;2;120;156;235m\u28a3\u001b[0m    \u001b[38;2;120;156;235m\u28e0\u28fb\u2883\u28fe\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28a0\u2807\u001b[0m\n                   \u001b[38;2;120;156;235m\u28b3\u001b[0m\u001b[38;2;214;212;204m\u28b9\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28df\u2803\u28a7\u001b[0m  \u001b[38;2;120;156;235m\u28b0\u28f3\u001b[0m\u001b[38;2;214;212;204m\u2847\u001b[0m\u001b[38;2;120;156;235m\u28f8\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28ff\u287f\u001b[0m\u001b[38;2;120;156;235m\u28b8\u001b[0m\n                   \u001b[38;2;120;156;235m\u2818\u284e\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28fe\u2806\u2818\u2844\u2880\u2807\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2803\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28bf\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2883\u2807\u001b[0m\n                    \u001b[38;2;120;156;235m\u28b1\u001b[0m\u001b[38;2;214;212;204m\u28b8\u2847\u001b[0m  \u001b[38;2;120;156;235m\u28c7\u287c\u001b[0m \u001b[38;2;214;212;204m\u28ff\u001b[0m \u001b[38;2;120;156;235m\u281f\u001b[0m\u001b[38;2;214;212;204m\u28e1\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ab\u280e\u001b[0m\n                   \u001b[38;2;120;156;235m\u28c0\u289c\u001b[0m\u001b[38;2;214;212;204m\u28e8\u001b[0m\u001b[38;2;120;156;235m\u28f5\u28f6\u2836\u2836\u001b[0m\u001b[38;2;214;212;204m\u28f4\u001b[0m\u001b[38;2;120;156;235m\u28a6\u001b[0m\u001b[38;2;214;212;204m\u28b9\u001b[0m\u001b[38;2;120;156;235m\u2846\u001b[0m\u001b[38;2;214;212;204m\u28fc\u001b[0m\u001b[38;2;120;156;235m\u288f\u001b[0m\u001b[38;2;214;212;204m\u2814\u2801\u001b[0m\n                 \u001b[38;2;120;156;235m\u2874\u001b[0m\u001b[38;2;214;212;204m\u28eb\u28f6\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u281f\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28f7\u001b[0m\u001b[38;2;120;156;235m\u28ff\u28e6\u2839\u001b[0m\u001b[38;2;214;212;204m\u28ff\u285f\u001b[0m\u001b[38;2;120;156;235m\u285c\u001b[0m\n                \u001b[38;2;120;156;235m\u28a0\u001b[0m\u001b[38;2;214;212;204m\u28b1\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u285f\u28ff\u001b[0m\u001b[38;2;214;212;204m\u285e\u280d\u2809\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2841\u28a6\u001b[0m\u001b[38;2;214;212;204m\u283b\u001b[0m\u001b[38;2;120;156;235m\u2844\u28c7\u001b[0m\n               \u001b[38;2;120;156;235m\u28a0\u001b[0m\u001b[38;2;214;212;204m\u28a3\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28f7\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28e7\u001b[0m\u001b[38;2;214;212;204m\u28e4\u001b[0m\u001b[38;2;120;156;235m\u28fc\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u2844\u2887\u28b9\u284c\u2824\u28c0\u001b[0m\n               \u001b[38;2;120;156;235m\u28ea\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28ff\u28ff\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28c4\u28f6\u28ed\u001b[0m\u001b[38;2;214;212;204m\u28fc\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u2884\u28a0\u28f7\u001b[0m \u001b[38;2;120;156;235m\u2808\u28a3\u2840\u001b[0m\n               \u001b[38;2;214;212;204m\u28ff\u28ee\u28eb\u28f5\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28cd\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u287f\u280f\u28a0\u28ff\u2807\u28e4\u2811\u2838\u28bf\u2844\u001b[0m\n               \u001b[38;2;214;212;204m\u2808\u285b\u001b[0m\u001b[38;2;76;126;255m\u28cd\u28fb\u283f\u283f\u28bf\u001b[0m\u001b[38;2;120;156;235m\u28f7\u287f\u284b\u28c9\u28e1\u2874\u28da\u280d\u28c1\u28c0\u001b[0m\u001b[38;2;76;126;255m\u2859\u2827\u001b[0m\u001b[38;2;120;156;235m\u285b\u001b[0m\u001b[38;2;76;126;255m\u28b7\u001b[0m\u001b[38;2;120;156;235m\u2841\u001b[0m\n              \u001b[38;2;214;212;204m\u28a0\u001b[0m\u001b[38;2;120;156;235m\u28fc\u28b1\u2808\u001b[0m\u001b[38;2;76;126;255m\u2809\u001b[0m\u001b[38;2;120;156;235m\u281b\u001b[0m\u001b[38;2;76;126;255m\u2809\u2809\u2809\u001b[0m\u001b[38;2;120;156;235m\u280b\u001b[0m\u001b[38;2;214;212;204m\u2809\u001b[0m\u001b[38;2;120;156;235m\u2889\u001b[0m\u001b[38;2;214;212;204m\u2889\u001b[0m\u001b[38;2;120;156;235m\u285e\u28f5\u28ff\u289f\u2865\u2834\u289e\u28ff\u288e\u001b[0m\u001b[38;2;214;212;204m\u28c4\u001b[0m\n              \u001b[38;2;120;156;235m\u28ff\u28ff\u001b[0m\u001b[38;2;214;212;204m\u2838\u001b[0m   \u001b[38;2;120;156;235m\u28b8\u001b[0m\u001b[38;2;76;126;255m\u28e7\u001b[0m\u001b[38;2;120;156;235m\u28f0\u28fe\u001b[0m\u001b[38;2;214;212;204m\u28f7\u001b[0m\u001b[38;2;120;156;235m\u2847\u280a\u28fc\u001b[0m\u001b[38;2;76;126;255m\u287f\u001b[0m\u001b[38;2;120;156;235m\u28d1\u28eb\u28fe\u2809\u2811\u28dc\u001b[0m\u001b[38;2;76;126;255m\u28fe\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28e7\u001b[0m\u001b[38;2;120;156;235m\u2840\u001b[0m\n             \u001b[38;2;120;156;235m\u28c0\u2818\u2838\u2840\u001b[0m   \u001b[38;2;120;156;235m\u28b8\u001b[0m\u001b[38;2;76;126;255m\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;214;212;204m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2841\u001b[0m \u001b[38;2;120;156;235m\u285f\u2801\u28bf\u2803\u2839\u28e7\u28e0\u2807\u001b[0m\u001b[38;2;76;126;255m\u28ff\u001b[0m\u001b[38;2;214;212;204m\u28ff\u28ff\u28e7\u001b[0m\u001b[38;2;120;156;235m\u2840\u001b[0m\n         \u001b[38;2;120;156;235m\u28c0\u2814\u280a\u2809\u001b[0m  \u001b[38;2;76;126;255m\u28e0\u001b[0m\u001b[38;2;120;156;235m\u2871\u2840\u001b[0m  \u001b[38;2;120;156;235m\u28b8\u001b[0m\u001b[38;2;76;126;255m\u28ff\u28cf\u28ff\u28ff\u28e7\u001b[0m \u001b[38;2;120;156;235m\u2883\u2854\u280a\u2826\u28e0\u281c\u001b[0m\u001b[38;2;76;126;255m\u28e1\u28fe\u28ff\u28ff\u28ff\u28ff\u28c7\u001b[0m\n        \u001b[38;2;120;156;235m\u285c\u2801\u001b[0m  \u001b[38;2;120;156;235m\u28c0\u2824\u001b[0m \u001b[38;2;76;126;255m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;76;126;255m\u28f7\u001b[0m\u001b[38;2;120;156;235m\u28f6\u001b[0m\u001b[38;2;76;126;255m\u28b8\u28e7\u001b[0m\u001b[38;2;120;156;235m\u2879\u001b[0m\u001b[38;2;76;126;255m\u28ff\u28ff\u28ff\u28ff\u28d7\u001b[0m\u001b[38;2;120;156;235m\u28ac\u001b[0m\u001b[38;2;76;126;255m\u28e4\u28c4\u001b[0m\u001b[38;2;120;156;235m\u28ed\u001b[0m\u001b[38;2;76;126;255m\u2834\u289e\u28db\u28eb\u286d\u28ed\u28fd\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;76;126;255m\u28ed\u001b[0m\u001b[38;2;120;156;235m\u28e4\u001b[0m\u001b[38;2;76;126;255m\u28c0\u001b[0m\n        \u001b[38;2;76;126;255m\u28e7\u2840\u001b[0m\u001b[38;2;120;156;235m\u2812\u2801\u001b[0m   \u001b[38;2;76;126;255m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28c7\u001b[0m\u001b[38;2;76;126;255m\u28bb\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;76;126;255m\u28ff\u28f7\u28ff\u28ff\u28ff\u001b[0m\u001b[38;2;120;156;235m\u287f\u2810\u001b[0m\u001b[38;2;76;126;255m\u28db\u28eb\u28f5\u28d6\u28ff\u287f\u28d7\u28f7\u28ef\u28ff\u28ff\u28ff\u28bf\u28ff\u001b[0m\u001b[38;2;120;156;235m\u28ff\u001b[0m\u001b[38;2;76;126;255m\u28ff\u001b[0m\u001b[38;2;120;156;235m\u2844\u001b[0m\n        \u001b[38;2;76;126;255m\u28ff\u28fd\u28f6\u28e4\u28c4\u28c0\u001b[0m\u001b[38;2;120;156;235m\u28c0\u001b[0m\u001b[38;2;76;126;255m\u287f\u283f\u001b[0m\u001b[38;2;120;156;235m\u2837\u281b\u001b[0m\u001b[38;2;76;126;255m\u28db\u28db\u28db\u28ed\u28e5\u28b6\u28fa\u28ff\u28f7\u28ff\u28ff\u28bf\u28fe\u28ef\u283f\u281f\u281b\u280b\u2809\u2809\u2809\u2809\u281b\u28bf\u2847\u001b[0m\n        \u001b[38;2;76;126;255m\u2839\u28ff\u287f\u28ff\u28f7\u287f\u28ef\u28ff\u28bf\u28fd\u28bd\u28ff\u28fd\u28fa\u28fe\u28ff\u287f\u28df\u28df\u287f\u283f\u289b\u001b[0m\u001b[38;2;120;156;235m\u284b\u2801\u28d0\u28e6\u28e4\u28e4\u001b[0m\u001b[38;2;76;126;255m\u28c0\u28c0\u28c0\u28e0\u001b[0m\u001b[38;2;120;156;235m\u28e4\u28fe\u2884\u2807\u001b[0m\n          \u001b[38;2;76;126;255m\u2809\u2813\u283f\u282f\u28ff\u28ff\u28ff\u28fd\u28ff\u28ff\u287f\u283f\u283f\u281b\u281b\u2809\u001b[0m\u001b[38;2;120;156;235m\u2801\u001b[0m   \u001b[38;2;120;156;235m\u2809\u281b\u283b\u283f\u001b[0m\u001b[38;2;76;126;255m\u28bf\u28ff\u28ff\u28ff\u28ff\u28ff\u283f\u001b[0m\u001b[38;2;120;156;235m\u281f\u280b\u001b[0m";

const ANSI_BANNER = `
${BRAILLE_MASCOT}

  ${B}${K}ALAN(1)${X}  —  Programmable personal computing environment on ${K}alan9${X}
  Everything is a file. Even an agent.

  ${B}STANDARD NAMESPACE${X}
    ${K}/proc${X}    Process lifecycle truth
    ${K}/agent${X}   AgentFS views of Agent Processes (/agent/<pid>)
    ${K}/srv${X}     Mountable file-server handles (aP protocol)
    ${K}/bin${X}     Tools & Agent Executables (/bin/alan, /bin/q)
    ${K}/lib${X}     Immutable Quartermaster packages (skill, mcp, tool, provider)
    ${K}/man${X}     Manual pages
    ${K}/mnt${X}     Explicitly authorized Host Mounts

  ${B}QUICKSTART${X}
    curl -fsSL https://alanworks.app/install.sh | sh
    alan login
    alan

  ${D}https://alanworks.app · https://github.com/thinksmart-systems/alan · Apache-2.0${X}
  ${D}by Morris Liu (https://realmorrisliu.com) · https://realmorrisliu.com/thoughts/tags/alan${X}
`;

function jsonResponse(payload, status, cacheControl = 'no-store') {
  return new Response(JSON.stringify(payload, null, 2) + '\n', {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': cacheControl,
      'x-content-type-options': 'nosniff',
    },
  });
}

async function serveInstaller(request, env, url) {
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    return new Response('Method Not Allowed\n', {
      status: 405,
      headers: { allow: 'GET, HEAD', 'content-type': 'text/plain; charset=utf-8' },
    });
  }

  const assetUrl = new URL('/install.sh', url.origin);
  const assetRequest = new Request(assetUrl.toString(), {
    method: request.method,
    headers: request.headers,
  });
  const assetResponse = await env.ASSETS.fetch(assetRequest);
  if (!assetResponse.ok && assetResponse.status !== 304) {
    return new Response('Installer script not found\n', {
      status: assetResponse.status === 404 ? 404 : 502,
      headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' },
    });
  }

  const headers = new Headers(assetResponse.headers);
  headers.set('content-type', 'text/x-shellscript; charset=utf-8');
  headers.set('cache-control', 'public, max-age=300');
  headers.set('x-content-type-options', 'nosniff');
  return new Response(request.method === 'HEAD' ? null : assetResponse.body, {
    status: assetResponse.status,
    headers,
  });
}

async function serveManifest(request, upstreamUrl, cacheMaxAge) {
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    const pathname = new URL(request.url).pathname;
    return jsonResponse(
      { error: 'method_not_allowed', message: `Use GET or HEAD for ${pathname}.` },
      405,
    );
  }

  let upstream;
  try {
    upstream = await fetch(upstreamUrl, {
      method: request.method,
      headers: {
        'user-agent': 'alan-website-worker',
        accept: 'application/json',
      },
      redirect: 'follow',
    });
  } catch {
    return jsonResponse(
      {
        error: 'upstream_unavailable',
        message: 'Unable to reach GitHub Releases for release manifest.',
        releases_url: RELEASES_URL,
      },
      502,
    );
  }

  if (upstream.status === 404) {
    return jsonResponse(
      {
        error: 'release_not_found',
        message: 'No published Alan release manifest is available yet.',
        releases_url: RELEASES_URL,
      },
      404,
      'public, max-age=60',
    );
  }

  if (!upstream.ok) {
    return jsonResponse(
      {
        error: 'upstream_error',
        message: 'Upstream release manifest fetch returned an unexpected status.',
        upstream_status: upstream.status,
        releases_url: RELEASES_URL,
      },
      502,
    );
  }

  const cacheControl = `public, max-age=${cacheMaxAge}`;

  if (request.method === 'HEAD') {
    return new Response(null, {
      status: 200,
      headers: {
        'content-type': 'application/json; charset=utf-8',
        'cache-control': cacheControl,
        'access-control-allow-origin': '*',
        'x-content-type-options': 'nosniff',
      },
    });
  }

  let bodyText;
  try {
    bodyText = await upstream.text();
    JSON.parse(bodyText);
  } catch {
    return jsonResponse(
      {
        error: 'invalid_manifest',
        message: 'Upstream release manifest was not valid JSON.',
        releases_url: RELEASES_URL,
      },
      502,
    );
  }

  return new Response(bodyText, {
    status: 200,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': cacheControl,
      'access-control-allow-origin': '*',
      'x-content-type-options': 'nosniff',
    },
  });
}

export default {
  async fetch(request, env) {
    const ua = (request.headers.get('user-agent') || '').toLowerCase();
    const url = new URL(request.url);
    if (url.hostname === 'www.alanworks.app') {
      return Response.redirect(`https://alanworks.app${url.pathname}${url.search}`, 301);
    }

    if (url.pathname === '/install' || url.pathname === '/install.sh') {
      return serveInstaller(request, env, url);
    }

    if (url.pathname === '/latest.json') {
      return serveManifest(request, LATEST_MANIFEST_UPSTREAM, 300);
    }

    if (url.pathname === '/beta.json') {
      return serveManifest(request, BETA_MANIFEST_UPSTREAM, 60);
    }

    const isRoot = url.pathname === '/' || url.pathname === '';
    if (isRoot && (ua.includes('curl') || ua.includes('wget') || ua.includes('httpie'))) {
      return new Response(ANSI_BANNER, {
        headers: {
          'content-type': 'text/plain; charset=utf-8',
          'cache-control': 'public, max-age=300',
          vary: 'User-Agent',
        },
      });
    }
    const res = await env.ASSETS.fetch(request);
    if (isRoot) {
      const headers = new Headers(res.headers);
      headers.set('vary', 'User-Agent');
      return new Response(res.body, {
        status: res.status,
        statusText: res.statusText,
        headers,
      });
    }
    return res;
  },
};
