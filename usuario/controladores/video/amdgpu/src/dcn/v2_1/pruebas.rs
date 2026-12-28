//! La prueba de la pantalla en la máquina real. Mira la suma de la imagen que
//! sale, así que nota una pantalla negra sin nadie delante. Al terminar deja
//! todo como estaba.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::registros::*;
use super::{calculo, medir_reloj, salida, Colores, Cuadro, Curva, ImagenCursor, MotorPantalla, Plano, SalidaActiva, PLAZO_CUADRO_US};
use crate::atom::Atom;
use pantalla::edid::Edid;
use crate::interfaz::{Bufer, Clase, FormatoPixel, MemoriaVideo, Modo, Registros, Superficie, R};

/// Una superficie propia con su memoria.
struct Lienzo {
    _memoria: Box<dyn Bufer>,
    s: Superficie,
}

fn lienzo(mem: &dyn MemoriaVideo, ancho: u32, alto: u32, formato: FormatoPixel, pinta: impl Fn(u32, u32) -> u32) -> R<Lienzo> {
    let paso = (ancho * 4).next_multiple_of(256);
    let largo = paso as usize * alto as usize;
    let memoria = mem.reservar(Clase::Video, largo, 65536)?;
    if memoria.largo() < largo {
        return Err(falla!("se pidieron {} bytes de video y llegaron {}", largo, memoria.largo()));
    }
    let base = memoria.puntero().cast::<u32>();
    for y in 0..alto {
        for x in 0..ancho {
            // SAFETY: `y * paso/4 + x` queda dentro de `largo`, comprobado
            // arriba, y la memoria es de este lienzo mientras vive.
            unsafe { base.add((y * paso / 4 + x) as usize).write_volatile(pinta(x, y)) };
        }
    }
    mem.vaciar_hdp();
    let s = Superficie { direccion: memoria.direccion(), ancho, alto, paso, formato };
    Ok(Lienzo { _memoria: memoria, s })
}

fn degradado(x: u32, y: u32) -> u32 {
    (x & 0xff) << 16 | (y & 0xff) << 8 | ((x + y) & 0xff)
}

struct Banco<'a> {
    regs: &'a dyn Registros,
    mem: &'a dyn MemoriaVideo,
}

impl Banco<'_> {
    /// La suma de la imagen, comprobando que no baila de un cuadro a otro.
    fn suma(&self, m: &MotorPantalla, s: &SalidaActiva) -> R<[u16; 3]> {
        let modo = m.modo_de(s)?;
        let p = Puerto::nuevo(self.regs);
        salida::esperar_cuadros(p, s.otg, 2, PLAZO_CUADRO_US)?;
        let (a, b) = (salida::suma_imagen(p, s.otg, &modo)?, salida::suma_imagen(p, s.otg, &modo)?);
        if a != b {
            return Err(falla!("la imagen quieta cambia sola: {:x?} y {:x?}", a, b));
        }
        Ok(a)
    }

    fn distintas(que: &str, a: [u16; 3], b: [u16; 3]) -> R<()> {
        if a == b { Err(falla!("{}: la imagen no cambió, suma {:x?}", que, a)) } else { Ok(()) }
    }

    fn mismas(que: &str, a: [u16; 3], b: [u16; 3]) -> R<()> {
        if a == b { Ok(()) } else { Err(falla!("{}: la suma era {:x?} y quedó {:x?}", que, a, b)) }
    }

    fn imagen(&self, m: &mut MotorPantalla, s: &SalidaActiva, fondo: &Lienzo) -> R<String> {
        let modo = m.modo_de(s)?;
        let negro = lienzo(self.mem, modo.ancho, modo.alto, FormatoPixel::Xrgb8888, |_, _| 0)?;
        m.cambiar_superficie(self.regs, s, &negro.s, true)?;
        let oscura = self.suma(m, s)?;
        m.cambiar_superficie(self.regs, s, &fondo.s, true)?;
        let clara = self.suma(m, s)?;
        Self::distintas("negro contra degradado", oscura, clara)?;
        // El negro deja de leerse antes de soltar su memoria.
        if m.cambio_pendiente(self.regs, s)? {
            return Err(falla!("el cambio de superficie sigue pendiente dos cuadros después"));
        }
        Ok(format!("negro {:x?}, degradado {:x?}", oscura, clara))
    }

    fn plano(&self, m: &mut MotorPantalla, s: &SalidaActiva) -> R<String> {
        let antes = self.suma(m, s)?;
        let l = lienzo(self.mem, 256, 128, FormatoPixel::Argb8888, |x, _| if x < 128 { 0xffff_ffff } else { 0x8000_0080 })?;
        let mut plano = Plano {
            superficie: l.s,
            origen: Cuadro { x: 0, y: 0, ancho: 256, alto: 128 },
            x: 100,
            y: 60,
            ancho: 256,
            alto: 128,
            alfa: 255,
            recta: false,
        };
        let mut sumas = Vec::new();
        for (x, ancho, alto, alfa) in [(100, 256, 128, 255), (300, 256, 128, 255), (100, 500, 250, 255), (100, 160, 80, 255), (-90, 256, 128, 128)] {
            plano = Plano { x, ancho, alto, alfa, ..plano };
            m.plano(self.regs, s, 0, Some(&plano))?;
            sumas.push(self.suma(m, s)?);
        }
        m.plano(self.regs, s, 0, None)?;
        let despues = self.suma(m, s)?;
        for (i, a) in sumas.iter().enumerate() {
            Self::distintas("segundo plano contra solo fondo", *a, antes)?;
            if let Some(b) = sumas.get(i + 1) {
                Self::distintas("mover, escalar o mezclar el plano", *a, *b)?;
            }
        }
        Self::mismas("quitar el segundo plano", antes, despues)?;
        Ok(format!("{} posiciones y escalas distintas; al quitarlo vuelve la imagen", sumas.len()))
    }

    fn cursor(&self, m: &mut MotorPantalla, s: &SalidaActiva) -> R<String> {
        let modo = m.modo_de(s)?;
        let antes = self.suma(m, s)?;
        let l = lienzo(self.mem, 64, 64, FormatoPixel::Argb8888, |x, y| if x > y { 0 } else { 0xffff_ffff })?;
        let k = ImagenCursor { direccion: l.s.direccion, ancho: 64, alto: 64, paso: 64, punta: (0, 0) };
        m.mover_cursor(self.regs, s, 200, 200)?;
        m.cursor(self.regs, s, Some(&k))?;
        let a = self.suma(m, s)?;
        m.mover_cursor(self.regs, s, 600, 300)?;
        let b = self.suma(m, s)?;
        m.mover_cursor(self.regs, s, -20, -20)?;
        let c = self.suma(m, s)?;
        m.mover_cursor(self.regs, s, modo.ancho as i32 + 10, 10)?;
        let fuera = self.suma(m, s)?;
        m.cursor(self.regs, s, None)?;
        let despues = self.suma(m, s)?;
        Self::distintas("cursor puesto", antes, a)?;
        Self::distintas("cursor movido", a, b)?;
        Self::distintas("cursor cortado por la esquina", antes, c)?;
        Self::mismas("cursor fuera de la pantalla", antes, fuera)?;
        Self::mismas("cursor quitado", antes, despues)?;
        Ok(String::from("se ve, se mueve, se corta en el borde y se quita"))
    }

    fn gama(&self, m: &mut MotorPantalla, s: &SalidaActiva) -> R<String> {
        let antes = self.suma(m, s)?;
        let igual = |v: Vec<u16>| Curva { rojo: v.clone(), verde: v.clone(), azul: v };
        let mut sumas = Vec::new();
        for curva in [igual(alloc::vec![0, 0]), igual(alloc::vec![65535, 0]), igual(alloc::vec![0, 16000, 65535])] {
            m.gama(self.regs, s, Some(&curva))?;
            sumas.push(self.suma(m, s)?);
        }
        m.gama(self.regs, s, None)?;
        let despues = self.suma(m, s)?;
        for (i, a) in sumas.iter().enumerate() {
            Self::distintas("curva de color", *a, antes)?;
            if let Some(b) = sumas.get(i + 1) {
                Self::distintas("cambiar la curva", *a, *b)?;
            }
        }
        Self::mismas("quitar la curva", antes, despues)?;
        Ok(format!("{} curvas; al quitarlas vuelve la imagen", sumas.len()))
    }

    fn modos(&self, m: &mut MotorPantalla, atom: &mut Atom, s: &SalidaActiva, fondo: &Lienzo) -> R<String> {
        let original = m.modo_de(s)?;
        let edid = Edid::leer(&m.leer_edid(self.regs, s.conector)?)?;
        // Un modo que nadie declara se rechaza sin tocar la pantalla.
        let raro = Modo { reloj_khz: original.reloj_khz + 1_230, ..original };
        if m.fijar_modo(self.regs, atom, s.conector, &raro, &fondo.s, Some(&edid), &Colores::default()).is_ok() {
            return Err(falla!("aceptó un modo que el monitor no declara: {:?}", raro));
        }
        if m.modo_de(s)? != original {
            return Err(falla!("rechazar un modo cambió el que estaba"));
        }
        let mut hechos = String::new();
        let mut probados: Vec<Modo> = Vec::new();
        for modo in edid.modos() {
            // Uno por tamaño y como mucho tres: cada cambio apaga un par de segundos el monitor.
            let repetido = probados.iter().chain([&original]).any(|x| (x.ancho, x.alto) == (modo.ancho, modo.alto));
            if modo.entrelazado || repetido || modo.reloj_khz > original.reloj_khz.max(165_000) || probados.len() == 3 {
                continue;
            }
            probados.push(modo);
            let nueva = m.fijar_modo(self.regs, atom, s.conector, &modo, &fondo.s, Some(&edid), &Colores::default())?;
            let medido = medir_reloj(Puerto::nuevo(self.regs), nueva.otg, modo.h_total, modo.v_total)?;
            if medido.abs_diff(modo.reloj_khz) > modo.reloj_khz / 200 {
                return Err(falla!("{}x{}: se pidieron {} kHz y salen {}", modo.ancho, modo.alto, modo.reloj_khz, medido));
            }
            if self.suma(m, &nueva)? == [0; 3] {
                return Err(falla!("{}x{}: la suma de la imagen es cero", modo.ancho, modo.alto));
            }
            hechos += &format!("{}x{} a {} kHz; ", modo.ancho, modo.alto, medido);
        }
        Ok(format!("{}el modo no declarado se rechazó", hechos))
    }
}

/// Corre todas las pruebas sobre la primera salida encendida. Los cambios de
/// modo apagan la imagen unos segundos.
pub fn probar(regs: &dyn Registros, atom: &mut Atom, motor: &mut MotorPantalla, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
    let mut v: Vec<(String, R<String>)> = Vec::new();
    let mut anotar = |que: &str, r: R<String>| v.push((format!("pantalla: {}", que), r));
    anotar("cuentas", calculo::comprobar().map(|()| String::from("coinciden con lo leído de la gráfica en marcha")));
    anotar("estado", Ok(motor.informe(regs)));
    for c in motor.conectores(regs) {
        if c.presente {
            let r = motor.leer_edid(regs, c.conector).and_then(|b| Edid::leer(&b));
            anotar(&format!("EDID del conector {}", c.conector), r.map(|e| format!("{}, {} modos", e.nombre(), e.modos().len())));
        }
    }
    let Some(s) = motor.salidas().first().copied() else {
        anotar("salida", Err(falla!("no hay ninguna salida encendida")));
        return v;
    };
    let vsync = motor.avisar_vsync(regs, &s, true).and_then(|()| {
        (0..3).try_for_each(|_| motor.esperar_vsync(regs, &s, PLAZO_CUADRO_US))?;
        let llegaron = motor.atender_vsync(regs);
        motor.avisar_vsync(regs, &s, false)?;
        if llegaron.contains(&s) { Ok(String::from("los cuadros avanzan y el aviso llega")) } else { Err(falla!("tres cuadros sin aviso de blanqueo")) }
    });
    anotar("vsync", vsync);

    let b = Banco { regs, mem };
    let fondo = motor.modo_de(&s).and_then(|m| lienzo(mem, m.ancho, m.alto, FormatoPixel::Xrgb8888, degradado));
    match &fondo {
        Err(f) => anotar("memoria", Err(f.clone())),
        Ok(fondo) => {
            let imagen = b.imagen(motor, &s, fondo);
            let sigue = imagen.is_ok();
            anotar("cambio de superficie", imagen);
            if sigue {
                anotar("segundo plano", b.plano(motor, &s));
                anotar("cursor", b.cursor(motor, &s));
                anotar("gama", b.gama(motor, &s));
                anotar("cambio de modo", b.modos(motor, atom, &s, fondo));
            }
        }
    }
    // Antes de soltar la memoria de los lienzos: la pantalla no puede quedar leyéndola.
    anotar("volver a lo del firmware", motor.restaurar(regs, atom).map(|()| String::from("la pantalla quedó como estaba")));
    drop(fondo);
    v
}
