//! What alignment, padding, wider maths and wider instructions each buy.
use std::{hint::black_box, time::Instant};
use glam::*;
use oneiroi_nodes::curve::nurbs::{CurveSegment, UnjoinedSegment, clamped_uniform_knots, RMF_STEPS};
use wide::f32x8;

const N: usize = 4096;

/// Words at 64 byte alignment, plus a chosen shift.
struct Words { raw: Vec<u32>, start: usize, len: usize }
impl Words {
    fn new(len: usize, shift: usize) -> Self {
        let raw = vec![0u32; len + 64];
        let start = (raw.as_ptr() as usize).wrapping_neg() % 64 / 4 + shift;
        Self { raw, start, len }
    }
    fn get(&self) -> &[u32] { &self.raw[self.start..][..self.len] }
    fn get_mut(&mut self) -> &mut [u32] { &mut self.raw[self.start..][..self.len] }
}

/// ns per element: the median of many runs, each long enough to time.
struct Case<'a> { name: &'static str, per: usize, run: Box<dyn FnMut() + 'a> }
fn table(title: &str, cases: Vec<Case>) {
    println!("\n{title}");
    let mut cases = cases;
    let mut times = vec![Vec::new(); cases.len()];
    let reps: Vec<usize> = cases.iter_mut().map(|c| {
        (c.run)();
        let s = Instant::now(); (c.run)(); (c.run)();
        ((2e6 / (s.elapsed().as_nanos() as f64 / 2.0)).ceil() as usize).max(1)
    }).collect();
    // Interleaved, so drift of the machine hits all of them alike.
    for _ in 0..41 {
        for (i, c) in cases.iter_mut().enumerate() {
            let s = Instant::now();
            for _ in 0..reps[i] { (c.run)(); }
            times[i].push(s.elapsed().as_nanos() as f64 / (reps[i] * c.per) as f64);
        }
    }
    let mut first = 0.0;
    for (i, c) in cases.iter().enumerate() {
        times[i].sort_by(f64::total_cmp);
        let m = times[i][20];
        if i == 0 { first = m; }
        println!("  {:<46} {:>8.2} ns  p10 {:>8.2} p90 {:>8.2}   {:>5.2}x", c.name, m, times[i][4], times[i][36], first / m);
    }
}

#[inline(always)]
fn fused(a: Vec4, b: Vec4, c: Vec4) -> Vec4 {
    #[cfg(target_feature = "fma")] return a.mul_add(b, c);
    #[cfg(not(target_feature = "fma"))] return a * b + c;
}
#[inline(always)]
fn fma8(a: f32x8, b: f32x8, c: f32x8) -> f32x8 {
    #[cfg(target_feature = "fma")] return a.mul_add(b, c);
    #[cfg(not(target_feature = "fma"))] return a * b + c;
}

/// CurveSegment as it could be in an aligned store: the same 96 bytes.
#[repr(C)] #[derive(Clone, Copy)]
struct Aligned { m: [Vec4; 4], start: Vec4, end: Vec4 } // length and cumulative in w
const _: () = assert!(size_of::<Aligned>() == 96 && size_of::<CurveSegment>() == 96);

/// The frame maths of CurveSegment for any 3-vector of glam.
macro_rules! frame_maths { ($m:ident, $V:ty) => { mod $m { use super::*;
    type V = $V;
    #[inline(always)] fn v(x: Vec4) -> V { <V>::from_vec4(x) }
    #[inline(always)] fn at(s: &Aligned, u: f32) -> (V, V) {
        let [a,b,c,d] = s.m; let us = Vec4::splat(u);
        let p = fused(fused(fused(a,us,b),us,c),us,d);
        let pos = v(p) / p.w;
        let d = fused(fused(a, Vec4::splat(u*3.0), b*2.0), us, c);
        (pos, (v(d) - d.w * pos) / p.w)
    }
    #[inline(always)] pub fn evaluate(s: &Aligned, u: f32) -> (V, V, V) {
        let (p, vel) = at(s, u);
        let t = vel.try_normalize().unwrap_or_else(|| at(s, if u + 0.001 <= 1.0 {u+0.001} else {u-0.001}).1.normalize_or_zero());
        (p, vel, t)
    }
    #[inline(always)] fn arc(from: V, to: V, n: V) -> V {
        // The shortest rotation, applied without a quaternion in between.
        let c = from.cross(to); let d = from.dot(to);
        if d < -0.9999 { return Quat::from_rotation_arc(from.into(), to.into()) * n }
        n * d + c.cross(n) + c * (c.dot(n) / (1.0 + d))
    }
    #[inline(always)] pub fn frame(s: &Aligned, u: f32) -> [V; 4] {
        let (p, _, t) = evaluate(s, u);
        let [a,b,c,d] = s.m;
        let end = |p: Vec4, d: Vec4, u: f32| (v(d)*p.w - v(p)*d.w).try_normalize().unwrap_or_else(|| evaluate(s,u).2);
        let (st, et) = (end(d,c,0.0), end(a+b+c+d, a*3.0+b*2.0+c, 1.0));
        let n = arc(st, t, v(s.start)).lerp(arc(et, t, v(s.end)), u);
        let n = (n - t * n.dot(t)).try_normalize().unwrap_or(t.any_orthonormal_vector());
        [p, t, n, t.cross(n).normalize_or_zero()]
    }
}}}
trait From4 { fn from_vec4(v: Vec4) -> Self; }
impl From4 for Vec3 { #[inline(always)] fn from_vec4(v: Vec4) -> Self { v.truncate() } }
impl From4 for Vec3A { #[inline(always)] fn from_vec4(v: Vec4) -> Self { Vec3A::from_vec4(v) } }
frame_maths!(f3, Vec3);
frame_maths!(f3a, Vec3A);

/// Position, velocity and tangent at eight u at once, a component a register.
struct Eight { p: [f32x8;3], t: [f32x8;3], speed: f32x8 }
#[inline(always)]
fn eight(m: &[[f32;4];4], u: f32x8) -> Eight {
    let s = |c: usize, r: usize| f32x8::splat(m[c][r]);
    let three = u * 3.0;
    let p = |r| fma8(fma8(fma8(s(0,r),u,s(1,r)),u,s(2,r)),u,s(3,r));
    let d = |r| fma8(fma8(s(0,r),three,s(1,r)*2.0),u,s(2,r));
    let w = f32x8::ONE / p(3); let dw = d(3);
    let pos = [p(0)*w, p(1)*w, p(2)*w];
    let v = [(d(0)-dw*pos[0])*w, (d(1)-dw*pos[1])*w, (d(2)-dw*pos[2])*w];
    let speed = (v[0]*v[0]+v[1]*v[1]+v[2]*v[2]).sqrt();
    let i = f32x8::ONE / speed.max(f32x8::splat(1e-20));
    Eight { p: pos, t: [v[0]*i, v[1]*i, v[2]*i], speed }
}
#[inline(always)] fn dot8(a:&[f32x8;3], b:&[f32x8;3]) -> f32x8 { a[0]*b[0]+a[1]*b[1]+a[2]*b[2] }

/// Length and transport of a segment like UnjoinedSegment::new, with the
/// samples made and the steps built eight at a time.
#[inline(always)]
fn unjoined8(m: &[[f32;4];4]) -> (f32, Mat3A, [f32;3], [f32;3]) {
    let mut p = [[0f32; 40]; 3]; let mut t = [[0f32; 40]; 3];
    for b in 0..4 {
        let u = f32x8::from(std::array::from_fn::<f32,8,_>(|i| (b*8+i) as f32 / RMF_STEPS as f32));
        let e = eight(m, u);
        for r in 0..3 {
            p[r][b*8..][..8].copy_from_slice(&e.p[r].to_array());
            t[r][b*8..][..8].copy_from_slice(&e.t[r].to_array());
        }
    }
    // Rodrigues-free: each step as two reflections of the carried vectors,
    // whose axes are found eight at a time.
    let load = |a: &[f32;40], o: usize| f32x8::from(<[f32;8]>::try_from(&a[o..o+8]).unwrap());
    let mut ax1 = [[0f32;4];32]; let mut ax2 = [[0f32;4];32];
    for b in 0..4 {
        let o = b*8;
        let v1: [f32x8;3] = std::array::from_fn(|r| load(&p[r],o+1)-load(&p[r],o));
        let t0: [f32x8;3] = std::array::from_fn(|r| load(&t[r],o));
        let t1: [f32x8;3] = std::array::from_fn(|r| load(&t[r],o+1));
        let k1 = f32x8::splat(2.0)/dot8(&v1,&v1).max(f32x8::splat(1e-8));
        let g = k1*dot8(&v1,&t0);
        let v2: [f32x8;3] = std::array::from_fn(|r| t1[r]-(t0[r]-g*v1[r]));
        let k2 = f32x8::splat(2.0)/dot8(&v2,&v2).max(f32x8::splat(1e-8));
        let (a,k1) = (v1.map(|x| x.to_array()), k1.to_array());
        let (c,k2) = (v2.map(|x| x.to_array()), k2.to_array());
        for i in 0..8 { ax1[o+i]=[a[0][i],a[1][i],a[2][i],k1[i]]; ax2[o+i]=[c[0][i],c[1][i],c[2][i],k2[i]]; }
    }
    let mut m3 = Mat3A::IDENTITY;
    for i in 0..RMF_STEPS as usize {
        for ax in [ax1[i], ax2[i]] {
            let k = ax[3]; let v = Vec3A::from_slice(&ax);
            m3.x_axis -= v * (k * v.dot(m3.x_axis));
            m3.y_axis -= v * (k * v.dot(m3.y_axis));
            m3.z_axis -= v * (k * v.dot(m3.z_axis));
        }
    }
    let nodes = [0.0, -0.538_469_3, 0.538_469_3, -0.906_179_85, 0.906_179_85, 0.,0.,0.].map(|n: f32| 0.5*(n+1.0));
    let weights = [0.568_888_9, 0.478_628_67, 0.478_628_67, 0.236_926_89, 0.236_926_89, 0.,0.,0.];
    let len = (eight(m, f32x8::from(nodes)).speed * f32x8::from(weights)).to_array().iter().sum::<f32>() * 0.5;
    (len, m3, [t[0][0],t[1][0],t[2][0]], [t[0][31],t[1][31],t[2][31]])
}

fn blossom(points: &[Vec4], knots: &[f32], span: usize, at: [f32; 3], origin: Vec3) -> Vec4 {
    // The points are homogeneous, so moving them scales with the weight.
    let moved = |point: Vec4| point - (origin * point.w).extend(0.0);
    let mut d = [
        moved(points[span - 3]),
        moved(points[span - 2]),
        moved(points[span - 1]),
        moved(points[span]),
    ];
    for level in 1..=3 {
        for j in (level..=3).rev() {
            let i = span - 3 + j;
            let width = knots[i + 4 - level] - knots[i];
            let alpha = if width > 0.0 {
                (at[level - 1] - knots[i]) / width
            } else {
                0.0
            };
            d[j] = d[j - 1] + (d[j] - d[j - 1]) * alpha;
        }
    }
    d[3]
}


/// The columns of the segment of `span` relative to its first point, and moved back, as UnjoinedSegment::new makes them.
fn made(points: &[Vec4], knots: &[f32], span: usize) -> ([[f32;4];4], [[f32;4];4]) {
    let f = points[span-3]; let origin = if f.w != 0.0 { f.xyz()/f.w } else { Vec3::ZERO };
    let (a,b) = (knots[span], knots[span+1]);
    let z = [[a,a,a],[a,a,b],[a,b,b],[b,b,b]].map(|at| blossom(points,knots,span,at,origin));
    let basis = Mat4::from_cols(vec4(-1.,3.,-3.,1.),vec4(3.,-6.,3.,0.),vec4(-3.,3.,0.,0.),vec4(1.,0.,0.,0.));
    let local = (Mat4::from_cols(z[0],z[1],z[2],z[3])*basis).to_cols_array_2d();
    let mut moved = local;
    for c in &mut moved { let w = c[3]; for (v,o) in c.iter_mut().zip(origin.to_array()) { *v += o*w; } }
    (local, moved)
}

fn segments() -> Vec<CurveSegment> {
    let pts: Vec<Vec4> = (0..N+3).map(|i| { let f = i as f32; vec4(f, (f*0.7).sin()*2.0, (f*1.3).cos(), 1.0) }).collect();
    let s = oneiroi_nodes::curve::nurbs::extract_segments(&pts, &clamped_uniform_knots(pts.len()));
    assert_eq!(s.len(), N); s
}

fn main() {
    println!("fma {} avx2 {} avx512 {}", cfg!(target_feature="fma"), cfg!(target_feature="avx2"), cfg!(target_feature="avx512f"));
    let segs = segments();
    let us: [f32; 8] = std::array::from_fn(|i| i as f32 / 7.0);
    let words: &[u32] = bytemuck::cast_slice(&segs);
    let shifted: Vec<Words> = [0,1,2,3].map(|s| { let mut w = Words::new(words.len(), s); w.get_mut().copy_from_slice(words); w }).into();
    let aligned: Vec<Aligned> = segs.iter().map(|s| { let w: [f32;24] = bytemuck::cast(*s); 
        Aligned { m: std::array::from_fn(|c| Vec4::from_slice(&w[c*4..])), start: vec4(w[18],w[19],w[20],w[16]), end: vec4(w[21],w[22],w[23],w[17]) }}).collect();

    // Sanity: the ports do what the originals do.
    for i in (0..N).step_by(97) { for u in us {
        let o = segs[i].frame(u);
        for f in [f3::frame(&aligned[i],u).map(|x| x), f3a::frame(&aligned[i],u).map(Vec3::from)] {
            assert!(f[0].distance(o.position) < 1e-2 && f[1].distance(o.tangent) < 1e-3 && f[2].distance(o.normal) < 2e-3, "{i} {u} {f:?} {o:?}");
        }
    }}

    // 1. Alignment alone: the very same code on data at 0, 4, 8, 12 bytes.
    let eval = |w: &[u32]| { let s: &[CurveSegment] = bytemuck::cast_slice(w); let mut acc = Vec3::ZERO;
        for s in s { for u in us { let (p,v,t) = s.evaluate(u); acc += p+v+t; } } black_box(acc); };
    table("evaluate a curve point (cubic, 96 byte segments), per point", vec![
        Case { name: "today, data at 16n", per: N*8, run: Box::new(|| eval(shifted[0].get())) },
        Case { name: "today, data at 16n+4", per: N*8, run: Box::new(|| eval(shifted[1].get())) },
        Case { name: "today, data at 16n+8", per: N*8, run: Box::new(|| eval(shifted[2].get())) },
        Case { name: "today, data at 16n+12", per: N*8, run: Box::new(|| eval(shifted[3].get())) },
        Case { name: "aligned Vec4 fields, Vec3 maths", per: N*8, run: Box::new(|| { let mut acc = Vec3::ZERO;
            for s in &aligned { for u in us { let (p,v,t) = f3::evaluate(s,u); acc += p+v+t; } } black_box(acc); }) },
        Case { name: "aligned Vec4 fields, Vec3A maths", per: N*8, run: Box::new(|| { let mut acc = Vec3A::ZERO;
            for s in &aligned { for u in us { let (p,v,t) = f3a::evaluate(s,u); acc += p+v+t; } } black_box(acc); }) },
        Case { name: "unaligned store, 8 points at once (f32x8)", per: N*8, run: Box::new(|| { let s: &[[[f32;4];6]] = bytemuck::cast_slice(shifted[1].get());
            let mut acc = f32x8::ZERO; let u = f32x8::from(us);
            for s in s { let m: &[[f32;4];4] = s[..4].try_into().unwrap(); let e = eight(m,u); for r in 0..3 { acc += e.p[r]+e.t[r]*e.speed+e.t[r]; } } black_box(acc); }) },
    ]);

    let mut out3 = vec![[Vec3::ZERO;4]; N*8]; let mut out4 = vec![[Vec3A::ZERO;4]; N*8]; let mut outm = out3.clone();
    let mut out3b = out3.clone(); let mut outu = Words::new(N*8*12, 1);
    table("frame on a curve (Sample Curve), per frame", vec![
        Case { name: "today, Vec3 in 48 bytes", per: N*8, run: Box::new(|| { for (o,s) in out3.chunks_exact_mut(8).zip(&segs) { for (o,u) in o.iter_mut().zip(us) { let f = s.frame(u); *o=[f.position,f.tangent,f.normal,f.binormal]; } } black_box(&mut out3); }) },
        Case { name: "Vec3 maths, rotation without quaternion", per: N*8, run: Box::new(|| { for (o,s) in outm.chunks_exact_mut(8).zip(&aligned) { for (o,u) in o.iter_mut().zip(us) { *o=f3::frame(s,u); } } black_box(&mut outm); }) },
        Case { name: "Vec3A maths, 48 bytes, read and written at 16n+4", per: N*8, run: Box::new(|| {
            let s: &[[[f32;4];6]] = bytemuck::cast_slice(shifted[1].get()); let o: &mut [[Vec3;4]] = bytemuck::cast_slice_mut(outu.get_mut());
            for (o,s) in o.chunks_exact_mut(8).zip(s) {
                let s = Aligned { m: [Vec4::from_array(s[0]),Vec4::from_array(s[1]),Vec4::from_array(s[2]),Vec4::from_array(s[3])], start: Vec4::new(s[4][2],s[4][3],s[5][0],0.), end: Vec4::from_slice(&s[5]).yzwx() };
                for (o,u) in o.iter_mut().zip(us) { *o=f3a::frame(&s,u).map(Vec3::from); } } black_box(&mut outu); }) },
        Case { name: "Vec3A maths, written as 48 bytes", per: N*8, run: Box::new(|| { for (o,s) in out3b.chunks_exact_mut(8).zip(&aligned) { for (o,u) in o.iter_mut().zip(us) { *o=f3a::frame(s,u).map(Vec3::from); } } black_box(&mut out3b); }) },
        Case { name: "Vec3A maths, written as 64 bytes", per: N*8, run: Box::new(|| { for (o,s) in out4.chunks_exact_mut(8).zip(&aligned) { for (o,u) in o.iter_mut().zip(us) { *o=f3a::frame(s,u); } } black_box(&mut out4); }) },
    ]);

    let pts: Vec<Vec4> = (0..N+3).map(|i| { let f = i as f32; vec4(f%50.0, (f*0.7).sin()*2.0, (f*1.3).cos(), 1.0) }).collect();
    let knots = clamped_uniform_knots(pts.len());
    let (mut worst, mut wl) = (0f32, 0f32);
    for (i, s) in segs.iter().enumerate().take(500) { let w: [f32;24] = bytemuck::cast(*s); let m: [[f32;4];4] = std::array::from_fn(|c| w[c*4..][..4].try_into().unwrap());
        let (l, m3, _, _) = unjoined8(&m); let n = m3 * Vec3A::from_slice(&w[18..]); 
        worst = worst.max(Vec3::from(n).distance(Vec3::from_slice(&w[21..]))); wl = wl.max((l-w[16]).abs()/w[16]); let _ = i; }
    println!("\nwide segment against the original: normal off by {worst:.5}, length by {wl:.6}");
    table("make a segment (NURBS Curve: 32 samples, length, transport), per segment", vec![
        Case { name: "today", per: N, run: Box::new(|| { for i in 0..N { black_box(UnjoinedSegment::new(&pts,&knots,i+3)); } }) },
        Case { name: "8 samples at once, all of the work", per: N, run: Box::new(|| { for i in 0..N { let (local, moved) = made(&pts,&knots,i+3); black_box((unjoined8(&local), moved)); } }) },
        Case { name: "only finding the columns", per: N, run: Box::new(|| { for i in 0..N { black_box(made(&pts,&knots,i+3)); } }) },
        Case { name: "8 samples at once", per: N, run: Box::new(|| { for s in &segs { let w: &[[f32;4];6] = bytemuck::cast_ref(s); let m: &[[f32;4];4] = w[..4].try_into().unwrap(); black_box(unjoined8(m)); } }) },
    ]);

    // 4. Light work over big arrays: what padding costs.
    for (label, n) in [("4k points, in cache", 4096usize), ("4M points, out of cache", 1<<22)] {
        let m = Mat4::from_rotation_y(0.3) * Mat4::from_translation(vec3(1.,2.,3.)); let a = Affine3A::from_mat4(m);
        let a3: Vec<Vec3> = (0..n).map(|i| vec3(i as f32,1.,2.)).collect(); let mut o3 = a3.clone();
        let mut o3b = a3.clone(); let mut o3c = a3.clone();
        let a4: Vec<Vec3A> = a3.iter().map(|v| (*v).into()).collect(); let mut o4 = a4.clone();
        table(&format!("transform points, {label}, per point"), vec![
            Case { name: "Vec3 in 12 bytes, Vec3 maths", per: n, run: Box::new(|| { for (o,p) in o3.iter_mut().zip(&a3) { *o = m.transform_point3(*p); } black_box(&mut o3); }) },
            Case { name: "Vec3 in 12 bytes, Vec3A maths", per: n, run: Box::new(|| { for (o,p) in o3b.iter_mut().zip(&a3) { *o = a.transform_point3a((*p).into()).into(); } black_box(&mut o3b); }) },
            Case { name: "Vec3A in 16 bytes", per: n, run: Box::new(|| { for (o,p) in o4.iter_mut().zip(&a4) { *o = a.transform_point3a(*p); } black_box(&mut o4); }) },
            Case { name: "Vec3 in 12 bytes, 8 at once", per: n, run: Box::new(|| { let c = m.to_cols_array_2d();
                for (o,p) in o3c.chunks_exact_mut(8).zip(a3.chunks_exact(8)) {
                    let l = |r: usize| f32x8::from(std::array::from_fn::<f32,8,_>(|i| p[i][r])); let (x,y,z)=(l(0),l(1),l(2));
                    let q: [[f32;8];3] = std::array::from_fn(|r| fma8(x,f32x8::splat(c[0][r]),fma8(y,f32x8::splat(c[1][r]),fma8(z,f32x8::splat(c[2][r]),f32x8::splat(c[3][r])))).to_array());
                    for i in 0..8 { o[i]=vec3(q[0][i],q[1][i],q[2][i]); } } black_box(&mut o3c); }) },
        ]);
    }
}
