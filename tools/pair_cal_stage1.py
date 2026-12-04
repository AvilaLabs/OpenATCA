#!/usr/bin/env python3
"""Stage 1 of w1-10 (pair calibration): can 5 parameters measured on addressed references
predict the offset D between two radars' fitted positions at a tested aircraft?

Everything is simulated from plots: each radar sees each reference n times (12 s scan), fits a
line per axis, and reports its fitted position at the middle of the common span. D = fit_0 - fit_1.
Five parameters D = c + tau*v + a_0 r_0 w_0 - a_1 r_1 w_1 are fitted by least squares on K
references and used to predict D at a held-out tested aircraft. Injected errors go beyond the
model one at a time and together. Local plane, NM and seconds. Test harness only.
usage: pair_cal_stage1.py [trials] [seed]
"""
import sys
import numpy as np

NM_FT = 6076.12
SCAN = 12.0
SR = 100 / NM_FT      # range noise, NM
SAZ = 3e-3            # azimuth noise, rad
AZ_BIAS = np.radians(0.13)
SITE = 0.16           # NM
CLK = 2.0             # s
CROSS = np.radians(60)

# name -> dict of injections
BASE = dict(sin=0.0, drift=0.0, rscale=0.0, places=False, alt=0.0, varied=False, turn=False)
SCEN = [
    ("baseline (ATC-302 only)", {}),
    ("az sinusoid 0.03 deg", dict(sin=0.03)),
    ("az sinusoid 0.10 deg", dict(sin=0.10)),
    ("az drift 0.02 deg/5 min", dict(drift=0.02)),
    ("range scale 1e-4", dict(rscale=1e-4)),
    ("refs 10-60 NM away", dict(places=True)),
    ("slant alt error 200 ft", dict(alt=200.0)),
    ("speeds 100-600 kt, any heading", dict(varied=True)),
    ("refs turn (90 deg at 3 deg/s)", dict(turn=True)),
    ("ALL, sinusoid 0.03", dict(sin=0.03, drift=0.02, rscale=1e-4, places=True, alt=200.0, varied=True, turn=True)),
    ("ALL, sinusoid 0.10", dict(sin=0.10, drift=0.02, rscale=1e-4, places=True, alt=200.0, varied=True, turn=True)),
    ("extra: refs 60-150 NM, sin 0.10", dict(sin=0.10, places="far")),
]


def unit(a):
    return np.stack([np.cos(a), np.sin(a)], -1)


def path(p_mid, v, t, turn):
    """position at time t (relative to the span middle). v: (...,2) NM/s. turn: None or (t0, dpsi, omega)."""
    if turn is None:
        return p_mid[..., None, :] + v[..., None, :] * t[..., :, None]
    t0, dpsi, om = turn          # shapes (...), heading change over [t0, t0+dpsi/om]
    sp = np.linalg.norm(v, axis=-1)
    h0 = np.arctan2(v[..., 1], v[..., 0])
    sg = np.sign(dpsi)
    om = np.abs(om)
    dur = np.abs(dpsi) / om
    # position at t0 and along the arc; integrate heading h(t)=h0+sg*om*clip(t-t0,0,dur)
    tt = t
    t0e, dure = t0[..., None], dur[..., None]
    spe, h0e, sge = sp[..., None], h0[..., None], sg[..., None]
    ome = om[..., None]
    pre = np.minimum(tt, t0e)                      # straight before
    arc = np.clip(tt - t0e, 0, dure)
    post = np.maximum(tt - t0e - dure, 0)
    x = spe * np.cos(h0e) * pre
    y = spe * np.sin(h0e) * pre
    # arc: integral cos(h0+sg om s) ds = (sin(h0+sg om arc)-sin(h0))/(sg om)
    k = sge * ome
    x = x + spe * (np.sin(h0e + k * arc) - np.sin(h0e)) / k
    y = y - spe * (np.cos(h0e + k * arc) - np.cos(h0e)) / k
    h1 = h0e + k * dure
    x = x + spe * np.cos(h1) * post
    y = y + spe * np.sin(h1) * post
    # shift so that the position at t=0 is p_mid
    t0z = np.zeros_like(t0e)
    pre0 = np.minimum(t0z, t0e); arc0 = np.clip(t0z - t0e, 0, dure); post0 = np.maximum(t0z - t0e - dure, 0)
    x0 = spe * np.cos(h0e) * pre0 + spe * (np.sin(h0e + k * arc0) - np.sin(h0e)) / k + spe * np.cos(h1) * post0
    y0 = spe * np.sin(h0e) * pre0 - spe * (np.cos(h0e + k * arc0) - np.cos(h0e)) / k + spe * np.sin(h1) * post0
    return p_mid[..., None, :] + np.stack([x - x0, y - y0], -1)


def observe(rng, rad, bias, p_mid, v, n, turn, alt_ft, alt_err_ft, inj, tglob):
    """fitted position and slope of one radar for aircraft of shape (N,K). returns pos (N,K,2), slope (N,K,2)."""
    N, K = p_mid.shape[:2]
    ph = rng.uniform(0, SCAN, (N, K, 1))
    k = np.arange(n) - (n - 1) / 2
    t = k[None, None, :] * SCAN + ph - SCAN / 2 * 0  # relative to span middle
    t = t - t.mean(-1, keepdims=True) * 0
    tc = t + bias["clk"][:, None, None]            # true time of observation
    q = path(p_mid, v, tc, turn)
    rel = q - rad[:, None, None, :]
    r = np.linalg.norm(rel, axis=-1)
    az = np.arctan2(rel[..., 1], rel[..., 0])
    gt = tglob[..., None] + t                      # global time of each plot, s
    a = bias["az"][:, None, None] + np.radians(inj["sin"]) * np.sin(az + bias["ph"][:, None, None]) \
        + np.radians(inj["drift"]) / 300.0 * bias["dsg"][:, None, None] * gt
    rr = r * (1 + bias["eps"][:, None, None])
    if inj["alt"]:
        h = alt_ft[..., None] / NM_FT
        rr = rr - h / np.maximum(r, 1.0) * (alt_err_ft[..., None] / NM_FT)
    rr = rr + rng.normal(0, SR, rr.shape)
    az2 = az + a + rng.normal(0, SAZ, az.shape)
    pos = rad[:, None, None, :] + rr[..., None] * unit(az2) + bias["site"][:, None, None, :]
    tb = t.mean(-1, keepdims=True)
    stt = ((t - tb) ** 2).sum(-1, keepdims=True)
    w = 1.0 / n + (0 - tb) * (t - tb) / stt
    fit = (w[..., None] * pos).sum(-2)
    slope = (((t - tb) / stt)[..., None] * pos).sum(-2)
    return fit, slope


def trial_set(rng, R, n, K, inj, N):
    rads = np.stack([-R * unit(np.zeros(N)), -R * unit(np.full(N, CROSS))], 1)   # (N,2,2)
    def bias():
        return [dict(az=rng.uniform(-1, 1, N) * AZ_BIAS, site=SITE * unit(rng.uniform(0, 2 * np.pi, N)),
                     clk=rng.uniform(-CLK, CLK, N), ph=rng.uniform(0, 2 * np.pi, N),
                     dsg=rng.choice([-1.0, 1.0], N), eps=rng.choice([-1.0, 1.0], N) * inj["rscale"]) for _ in range(2)]
    b = bias()
    M = K + 1                                       # last one is the held-out tested aircraft
    # positions
    ang = rng.uniform(0, 2 * np.pi, (N, M))
    far = inj["places"] == "far"
    dist = rng.uniform(60, 150, (N, M)) if far else rng.uniform(10, 60, (N, M)) if inj["places"] else rng.uniform(0, 5, (N, M))
    p = dist[..., None] * unit(ang)
    p[:, K] = 0.0
    sp = (rng.uniform(100, 600, (N, M)) if inj["varied"] else rng.uniform(250, 480, (N, M))) / 3600.0
    hd = rng.uniform(0, 2 * np.pi, (N, M))
    v = sp[..., None] * unit(hd)
    # reference times: spread over the last 10 min; the tested one is "now"
    tglob = rng.uniform(-600, 0, (N, M)); tglob[:, K] = 0.0
    turn = None
    if inj["turn"]:
        turn = (rng.uniform(-60, 60, (N, M)), np.radians(90) * rng.choice([-1.0, 1.0], (N, M)),
                np.full((N, M), np.radians(3.0)))
        # the tested aircraft goes straight
        turn[0][:, K] = 1e9
    alt = rng.uniform(5000, 40000, (N, M))
    aerr = rng.choice([-1.0, 1.0], (N, M)) * inj["alt"]
    fits = []
    for i in range(2):
        f, s = observe(rng, rads[:, i], b[i], p, v, n, turn, alt, aerr, inj, tglob)
        fits.append((f, s))
    D = fits[0][0] - fits[1][0]                      # (N,M,2)
    vfit = 0.5 * (fits[0][1] + fits[1][1])           # NM/s
    # design: columns c_x, c_y, tau*v, a0*R*w0, a1*R*w1 (a scaled by R so columns are O(1))
    def col(i):
        rel = 0.5 * 0 + fits[i][0] - rads[:, i][:, None, :]
        r = np.linalg.norm(rel, axis=-1, keepdims=True)
        w = np.stack([-rel[..., 1], rel[..., 0]], -1) / r      # unit, perpendicular
        return r * w / R
    A = np.zeros((N, M, 2, 5))
    A[:, :, 0, 0] = 1; A[:, :, 1, 1] = 1
    A[:, :, :, 2] = vfit
    A[:, :, :, 3] = col(0)
    A[:, :, :, 4] = -col(1)
    Ar = A[:, :K].reshape(N, 2 * K, 5)
    y = D[:, :K].reshape(N, 2 * K)
    AtA = np.einsum("nij,nik->njk", Ar, Ar) + 1e-8 * np.eye(5)
    th = np.linalg.solve(AtA, np.einsum("nij,ni->nj", Ar, y)[..., None])[..., 0]
    res = y - np.einsum("nij,nj->ni", Ar, th)
    s = np.sqrt((res ** 2).sum(1) / (2 * K - 5))          # per-axis post-fit scatter
    pred = np.einsum("nij,nj->ni", A[:, K], th)
    e = D[:, K] - pred
    Ht = A[:, K]
    s2 = (s ** 2)[:, None, None]
    S = np.einsum("nij,njk,nlk->nil", Ht, np.linalg.inv(AtA), Ht) * s2 + s2 * np.eye(2)
    return s, e, S


def join_report(N, seed):
    rng = np.random.default_rng(seed)
    print(f"\njoin test on the fit, {N} trials, one window, U = |e| + 3 sqrt(lmax S) < delta; singles joined (want 1) and pairs joined at separation s (want 0), pairs share the velocity")
    print("R   n  K | scenario                  | delta     | single | pair .1  .2  .3  .5  1.0  1.5 NM")
    seps = (0.1, 0.2, 0.3, 0.5, 1.0, 1.5)
    for R in (40, 226):
        for n in (25, 8):
            for K in (20, 6, 0):
                for name, d in [SCEN[0], SCEN[9], SCEN[10]]:
                    inj = dict(BASE); inj.update(d)
                    if K > 0:
                        _, e, S = trial_set(rng, R, n, K, inj, N)
                    else:
                        e, S = k0(rng, R, n, inj, N)
                    lam = np.linalg.eigvalsh(S)[:, -1]
                    sp = np.sqrt((R * SAZ) ** 2 + SR ** 2) * np.sqrt(2)   # one plot of each radar, worst axis
                    for dname, delta in (("0.25 fixed", 0.25), (f"d_ij {max(0.25, sp):.2f}", max(0.25, sp))):
                        def pj(sep):
                            t = rng.uniform(0, 2 * np.pi, N)
                            e2 = e + sep * unit(t)
                            u = np.linalg.norm(e2, axis=1) + 3 * np.sqrt(lam)
                            return np.mean(u < delta)
                        row = " ".join(f"{pj(x):.3f}" for x in seps)
                        print(f"{R:3d} {n:2d} {K:2d} | {name:25s} | {dname:9s} | {pj(0.0):.3f}  | {row}")


def k0(rng, R, n, inj, N):
    """no references: D of a single tested aircraft against zero, S = fit noise + design-time bias."""
    rads = np.stack([-R * unit(np.zeros(N)), -R * unit(np.full(N, CROSS))], 1)
    b = [dict(az=rng.uniform(-1, 1, N) * AZ_BIAS, site=SITE * unit(rng.uniform(0, 2 * np.pi, N)),
              clk=rng.uniform(-CLK, CLK, N), ph=rng.uniform(0, 2 * np.pi, N),
              dsg=rng.choice([-1.0, 1.0], N), eps=rng.choice([-1.0, 1.0], N) * inj["rscale"]) for _ in range(2)]
    p = np.zeros((N, 1, 2))
    sp = rng.uniform(250, 480, (N, 1)) / 3600.0
    v = sp[..., None] * unit(rng.uniform(0, 2 * np.pi, (N, 1)))
    z = np.zeros((N, 1)); alt = rng.uniform(5000, 40000, (N, 1))
    f = [observe(rng, rads[:, i], b[i], p, v, n, None, alt, z + inj["alt"], inj, z)[0] for i in range(2)]
    e = (f[0] - f[1])[:, 0]
    S = np.zeros((2, 2))
    for i in range(2):
        u = unit(np.array([0.0, CROSS][i])); w = np.array([-u[1], u[0]])
        S += (np.outer(u, u) * SR ** 2 + np.outer(w, w) * (R * SAZ) ** 2) / n
        S += np.outer(w, w) * (R * AZ_BIAS) ** 2 / 3
    S += np.eye(2) * (SITE ** 2 + (CLK / 3600 * 480) ** 2 / 3)
    return e, np.broadcast_to(S, (N, 2, 2))


def main():
    N = int(sys.argv[1]) if len(sys.argv) > 1 else 1000
    seed = int(sys.argv[2]) if len(sys.argv) > 2 else 1
    rng = np.random.default_rng(seed)
    print(f"stage 1, {N} trials per row, seed {seed}; per-axis NM")
    print("fit noise per axis (D of two n-plot fits, noise-only floor R*3mrad/sqrt(n)): "
          + ", ".join(f"R{R} n{n}: {R * SAZ / np.sqrt(n):.3f}" for R in (40, 226) for n in (8, 25)))
    print("R   n  K | scenario                           | post-fit s (rms) | held-out e rms/axis  p95 |e|  | ratio e/baseline-e")
    base = {}
    for R in (40, 226):
        for n in (25, 8):
            for K in (20, 6):
                for name, d in SCEN:
                    inj = dict(BASE); inj.update(d)
                    s, e, _ = trial_set(rng, R, n, K, inj, N)
                    srms = np.sqrt(np.mean(s ** 2))
                    erms = np.sqrt(np.mean(e ** 2))
                    p95 = np.percentile(np.linalg.norm(e, axis=1), 95)
                    if name.startswith("baseline"):
                        base[(R, n, K)] = erms
                    flag = "  >0.3" if erms > 0.3 else ""
                    print(f"{R:3d} {n:2d} {K:2d} | {name:34s} | {srms:.3f} | {erms:.3f}  {p95:.3f} | x{erms / base[(R, n, K)]:.2f}{flag}")


if __name__ == "__main__":
    if len(sys.argv) > 3 and sys.argv[3] == "join":
        join_report(int(sys.argv[1]), int(sys.argv[2]))
    else:
        main()
