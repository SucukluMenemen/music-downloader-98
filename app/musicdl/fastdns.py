"""App-only fast name lookup.

Windows' own lookup on this PC waits ~10 s per new name (a network adapter points at DNS servers
that don't answer). Instead of changing system settings, this app asks the router / public DNS
directly and caches answers. Falls back to Windows' lookup if that fails.
"""
import socket
import threading
import time

import dns.resolver

SERVERS = ["192.168.1.1", "1.1.1.1", "8.8.8.8"]
_orig = socket.getaddrinfo
_cache: dict = {}
_lock = threading.Lock()
_res = dns.resolver.Resolver(configure=False)
_res.nameservers = SERVERS
_res.timeout = 2
_res.lifetime = 4


def _lookup(host):
    now = time.time()
    with _lock:
        hit = _cache.get(host)
        if hit and hit[1] > now:
            return hit[0]
    ans = _res.resolve(host, "A")
    ips = [r.address for r in ans]
    with _lock:
        _cache[host] = (ips, now + max(60, min(ans.rrset.ttl, 3600)))
    return ips


def _getaddrinfo(host, port, family=0, type=0, proto=0, flags=0):
    if isinstance(host, bytes):
        host = host.decode()
    if (not host or host == "localhost" or family == socket.AF_INET6
            or all(c.isdigit() or c == "." for c in host) or ":" in host):
        return _orig(host, port, family, type, proto, flags)
    try:
        ips = _lookup(host.rstrip("."))
    except Exception:
        return _orig(host, port, family, type, proto, flags)
    out = []
    for ip in ips:
        out += _orig(ip, port, socket.AF_INET, type, proto, flags | socket.AI_NUMERICHOST)
    return out


def install():
    socket.getaddrinfo = _getaddrinfo


def aria2_args():
    """aria2c's built-in DNS can query these servers directly too."""
    return ["--async-dns=true", "--async-dns-server=" + ",".join(SERVERS)]


NET_ERRORS = ("getaddrinfo", "Failed to resolve", "Temporary failure in name resolution", "timed out",
              "Network is unreachable", "No route to host", "Connection reset", "Connection aborted")


def is_network_error(ex):
    return any(e.lower() in str(ex).lower() for e in NET_ERRORS)


def online():
    """Is the internet reachable right now? True if any of a few quick checks works, so one slow
    DNS server (e.g. a busy router) isn't mistaken for no internet."""
    checks = (lambda: _res.resolve("www.youtube.com", "A")[0].address,
              lambda: _orig("www.youtube.com", 443, socket.AF_INET)[0][4][0],
              lambda: "1.1.1.1")
    for get_ip in checks:
        try:
            socket.create_connection((get_ip(), 443), 4).close()
            return True
        except Exception:
            continue
    return False
