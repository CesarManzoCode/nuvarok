; Lo que `compositor.c` no puede decir en C: lecturas con límite, el sombreador de
; vértices y la entrada y la salida de los de píxeles (`@NOMBRE@` es cada función).
target triple = "amdgcn--"

declare i32 @llvm.amdgcn.raw.buffer.load.i32(<4 x i32>, i32, i32, i32 immarg)
declare i8 @llvm.amdgcn.raw.buffer.load.i8(<4 x i32>, i32, i32, i32 immarg)
declare <2 x float> @llvm.amdgcn.struct.buffer.load.v2f32(<4 x i32>, i32, i32, i32, i32 immarg)
declare void @llvm.amdgcn.exp.f32(i32 immarg, i32 immarg, float, float, float, float, i1 immarg, i1 immarg)
declare void @llvm.amdgcn.exp.compr.v2f16(i32 immarg, i32 immarg, <2 x half>, <2 x half>, i1 immarg, i1 immarg)
declare float @llvm.amdgcn.interp.p1(float, i32 immarg, i32 immarg, i32)
declare float @llvm.amdgcn.interp.p2(float, float, i32 immarg, i32 immarg, i32)
declare float @llvm.floor.f32(float)
declare <4 x float> @llvm.amdgcn.image.sample.lz.2d.v4f32.f32.v8i32.v4i32(i32 immarg, float, float, <8 x i32>, <4 x i32>, i1 immarg, i32 immarg, i32 immarg)

define i32 @leer32(ptr addrspace(4) %t, i32 %d, i32 %b) alwaysinline {
  %o = zext i32 %d to i64
  %p = getelementptr i8, ptr addrspace(4) %t, i64 %o
  %r = load <4 x i32>, ptr addrspace(4) %p, align 16, !invariant.load !0
  %v = call i32 @llvm.amdgcn.raw.buffer.load.i32(<4 x i32> %r, i32 %b, i32 0, i32 0)
  ret i32 %v
}

define i32 @leer8(ptr addrspace(4) %t, i32 %d, i32 %b) alwaysinline {
  %o = zext i32 %d to i64
  %p = getelementptr i8, ptr addrspace(4) %t, i64 %o
  %r = load <4 x i32>, ptr addrspace(4) %p, align 16, !invariant.load !0
  %v = call i8 @llvm.amdgcn.raw.buffer.load.i8(<4 x i32> %r, i32 %b, i32 0, i32 0)
  %z = zext i8 %v to i32
  ret i32 %z
}

define <4 x float> @muestrear(ptr addrspace(4) %t, i32 %a, i32 %b, float %u, float %v) alwaysinline {
  %ao = zext i32 %a to i64
  %ap = getelementptr i8, ptr addrspace(4) %t, i64 %ao
  %ad = load <8 x i32>, ptr addrspace(4) %ap, align 32, !invariant.load !0
  %bo = zext i32 %b to i64
  %bp = getelementptr i8, ptr addrspace(4) %t, i64 %bo
  %bd = load <4 x i32>, ptr addrspace(4) %bp, align 16, !invariant.load !0
  %c = call <4 x float> @llvm.amdgcn.image.sample.lz.2d.v4f32.f32.v8i32.v4i32(i32 15, float %u, float %v, <8 x i32> %ad, <4 x i32> %bd, i1 false, i32 0, i32 0)
  ret <4 x float> %c
}

; Posición en puntos del destino; en 0xC0 de la tabla, dos entre su ancho y su alto.
define amdgpu_vs void @vertices(ptr addrspace(4) inreg %t, i32 %n) #0 {
  %r = load <4 x i32>, ptr addrspace(4) %t, align 16, !invariant.load !0
  %pe = getelementptr i8, ptr addrspace(4) %t, i64 192
  %e = load <2 x float>, ptr addrspace(4) %pe, align 16, !invariant.load !0
  %v = call <2 x float> @llvm.amdgcn.struct.buffer.load.v2f32(<4 x i32> %r, i32 %n, i32 0, i32 0, i32 0)
  %m = fmul <2 x float> %v, %e
  %c = fadd <2 x float> %m, <float -1.0, float -1.0>
  %cx = extractelement <2 x float> %c, i32 0
  %cy = extractelement <2 x float> %c, i32 1
  %x = extractelement <2 x float> %v, i32 0
  %y = extractelement <2 x float> %v, i32 1
  call void @llvm.amdgcn.exp.f32(i32 12, i32 15, float %cx, float %cy, float 0.0, float 1.0, i1 true, i1 false)
  call void @llvm.amdgcn.exp.f32(i32 32, i32 15, float %x, float %y, float 0.0, float 1.0, i1 false, i1 false)
  ret void
}

; PIXELES
declare <4 x float> @NOMBRE@(ptr addrspace(4), i32, i32)
define amdgpu_ps void @ps_NOMBRE@(ptr addrspace(4) inreg %t, i32 inreg %m, <2 x float> %muestra, <2 x float> %centro) #0 {
  %i = extractelement <2 x float> %centro, i32 0
  %j = extractelement <2 x float> %centro, i32 1
  %x1 = call float @llvm.amdgcn.interp.p1(float %i, i32 0, i32 0, i32 %m)
  %x2 = call float @llvm.amdgcn.interp.p2(float %x1, float %j, i32 0, i32 0, i32 %m)
  %y1 = call float @llvm.amdgcn.interp.p1(float %i, i32 1, i32 0, i32 %m)
  %y2 = call float @llvm.amdgcn.interp.p2(float %y1, float %j, i32 1, i32 0, i32 %m)
  %xf = call float @llvm.floor.f32(float %x2)
  %yf = call float @llvm.floor.f32(float %y2)
  %x = fptosi float %xf to i32
  %y = fptosi float %yf to i32
  %c = call <4 x float> @NOMBRE@(ptr addrspace(4) %t, i32 %x, i32 %y)
  %h = fptrunc <4 x float> %c to <4 x half>
  %a = shufflevector <4 x half> %h, <4 x half> poison, <2 x i32> <i32 0, i32 1>
  %b = shufflevector <4 x half> %h, <4 x half> poison, <2 x i32> <i32 2, i32 3>
  call void @llvm.amdgcn.exp.compr.v2f16(i32 0, i32 15, <2 x half> %a, <2 x half> %b, i1 true, i1 true)
  ret void
}
