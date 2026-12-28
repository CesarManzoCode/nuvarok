//! La tabla de potencia de Vega 10. El BIOS no la trae hecha: se arma con sus
//! tablas de relojes y tensiones, sus órdenes (que dan los divisores de cada
//! reloj) y sus datos de la placa. Fuentes en
//! `docs/investigacion/externa/I-124.md`.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::atom::{Atom, Orden};
use crate::interfaz::{Bloque, Falla, R, Registros};

/// Lo que mide la tabla.
const LARGO: usize = 800;

/// Tablas de datos del BIOS.
const DATOS_FIRMWARE: usize = 4;
const DATOS_SMU: usize = 8;
const DATOS_POTENCIA: usize = 15;
const DATOS_PERFIL_ASIC: usize = 31;
const DATOS_TENSIONES: usize = 32;

/// La orden que calcula los divisores de un reloj, y para cuál.
const ORDEN_DIVISORES: u8 = 60;
const RELOJ_CUALQUIERA: u32 = 0;
const RELOJ_GRAFICOS: u32 = 1;
const RELOJ_DE_MEMORIA: u32 = 2;

/// Desde aquí, una tensión de la tabla es el número de una fuga sin resolver.
const TENSION_VIRTUAL: u16 = 0xff01;
/// `DF_CS_AON0_DramBaseAddress0`: en los bits 7:4, cómo se reparte la memoria.
const DF_REPARTO: u32 = 0x44;
const CANALES: [u32; 9] = [1, 2, 0, 4, 0, 8, 0, 16, 2];
const ANCHO_HBM: u32 = 128;

/// La tabla armada y lo que la acompaña.
#[derive(Clone, Debug)]
pub struct Armada {
    pub tabla: Vec<u8>,
    /// Ganancia y corrimiento del lector de corriente del regulador.
    pub telemetria: u32,
    /// La tensión del chip con que arrancó, en mV.
    pub tension_arranque: u32,
    /// El límite de consumo, en W.
    pub potencia: u32,
    /// La temperatura objetivo del ventilador; `None` si la placa no tiene.
    pub ventilador: Option<u32>,
}

fn falta(que: &str) -> Falla {
    Falla::nueva(format!("tabla de potencia de Vega 10: {que}"))
}

/// Lecturas con límite de una tabla del BIOS.
#[derive(Clone, Copy)]
struct Datos<'a>(&'a [u8]);

impl Datos<'_> {
    fn u8(&self, en: usize) -> R<u8> {
        self.0.get(en).copied().ok_or_else(|| falta(&format!("faltan datos en {en:#x}")))
    }
    fn u16(&self, en: usize) -> R<u16> {
        Ok(u16::from_le_bytes([self.u8(en)?, self.u8(en.saturating_add(1))?]))
    }
    fn u32(&self, en: usize) -> R<u32> {
        Ok(u32::from(self.u16(en)?) | u32::from(self.u16(en.saturating_add(2))?) << 16)
    }
}

/// La tabla que se escribe; los lugares son constantes y caben.
struct Tabla(Vec<u8>);

impl Tabla {
    fn bytes(&mut self, en: usize, b: &[u8]) {
        if let Some(d) = self.0.get_mut(en..en.saturating_add(b.len())) {
            d.copy_from_slice(b);
        }
    }
    fn u8(&mut self, en: usize, v: u32) {
        self.bytes(en, &[v as u8]);
    }
    fn u16(&mut self, en: usize, v: u32) {
        self.bytes(en, &(v as u16).to_le_bytes());
    }
    fn u32(&mut self, en: usize, v: u32) {
        self.bytes(en, &v.to_le_bytes());
    }
}

/// El código de tensión del regulador.
fn vid(mv: u16) -> u32 {
    6200u32.saturating_sub(u32::from(mv) * 4) / 25 & 0xff
}

/// Una subtabla de la del BIOS: dónde empieza su primera entrada y cuántas trae.
fn subtabla(p: Datos<'_>, puntero: usize, maximo: usize) -> R<(u8, usize, usize)> {
    let en = usize::from(p.u16(puntero)?);
    if en == 0 {
        return Err(falta(&format!("el BIOS no trae la subtabla de {puntero:#x}")));
    }
    let (revision, cuantas) = (p.u8(en)?, usize::from(p.u8(en + 1)?));
    if cuantas == 0 || cuantas > maximo {
        return Err(falta(&format!("la subtabla de {puntero:#x} dice traer {cuantas} entradas")));
    }
    Ok((revision, en + 2, cuantas))
}

fn tensiones(p: Datos<'_>, puntero: usize, maximo: usize) -> R<Vec<u16>> {
    let (_, en, n) = subtabla(p, puntero, maximo)?;
    (0..n)
        .map(|i| -> R<u16> {
            let v = p.u16(en + i * 2)?;
            if v >= TENSION_VIRTUAL {
                return Err(falta("la tensión es la de una fuga que no se sabe resolver"));
            }
            Ok(v)
        })
        .collect()
}

fn tension(tabla: &[u16], indice: u8) -> R<u16> {
    tabla.get(usize::from(indice)).copied().ok_or_else(|| falta("un reloj apunta fuera de la tabla de tensiones"))
}

/// Un reloj (10 kHz) y el índice de su tensión.
#[derive(Clone, Copy)]
struct Nivel {
    reloj: u32,
    tension: u8,
}

fn niveles(p: Datos<'_>, puntero: usize) -> R<Vec<Nivel>> {
    let (_, en, n) = subtabla(p, puntero, 8)?;
    (0..n).map(|i| -> R<Nivel> { Ok(Nivel { reloj: p.u32(en + i * 5)?, tension: p.u8(en + i * 5 + 4)? }) }).collect()
}

/// Los escalones de un reloj: sus valores sin repetir, en orden creciente.
fn escalones(lista: &[Nivel]) -> Vec<Nivel> {
    let mut s: Vec<Nivel> = Vec::new();
    for n in lista {
        if s.last().is_none_or(|a| a.reloj < n.reloj) {
            s.push(*n);
        }
    }
    s
}

/// El escalón `i`, repitiendo el último hasta llenar la tabla.
fn escalon<T: Copy>(lista: &[T], i: usize) -> R<T> {
    lista.get(i).or_else(|| lista.last()).copied().ok_or_else(|| falta("una tabla de relojes vacía"))
}

struct Divisores {
    did: u32,
    multiplicador: u32,
    disperso: u32,
    paso: u32,
    dispersion: u32,
}

/// Le pide al BIOS los divisores de un reloj (10 kHz).
fn divisores(atom: &mut Atom, regs: &dyn Registros, tipo: u32, reloj: u32) -> R<Divisores> {
    let mut p = [0u32; 8];
    p[0] = reloj & 0x00ff_ffff | tipo << 24;
    atom.ejecutar(regs, Orden::Indice(ORDEN_DIVISORES), &mut p)?;
    let d = Divisores {
        did: p[0] >> 24,
        multiplicador: p[1],
        disperso: p[2],
        paso: p[3] & 0xffff,
        dispersion: p[3] >> 16 & 0xff,
    };
    if d.did == 0 {
        return Err(falta(&format!("el BIOS no dio divisor para {} kHz", reloj.saturating_mul(10))));
    }
    Ok(d)
}

fn did(atom: &mut Atom, regs: &dyn Registros, reloj: u32) -> R<u32> {
    Ok(divisores(atom, regs, RELOJ_CUALQUIERA, reloj)?.did)
}

/// Arma la tabla. Se llama antes de arrancar los motores.
pub fn armar(atom: &mut Atom, regs: &dyn Registros) -> R<Armada> {
    let potencia = atom.tabla_datos(DATOS_POTENCIA)?.bytes.to_vec();
    let p = Datos(&potencia);
    let firmware = atom.tabla_datos(DATOS_FIRMWARE)?.bytes.to_vec();
    let smu = atom.tabla_datos(DATOS_SMU)?.bytes.to_vec();
    let tensiones_bios = atom.tabla_datos(DATOS_TENSIONES)?.bytes.to_vec();
    let perfil = atom.tabla_datos(DATOS_PERFIL_ASIC)?;
    if perfil.formato != 4 || !matches!(perfil.contenido, 1 | 2) {
        return Err(falta(&format!("perfil del chip de formato {}.{}", perfil.formato, perfil.contenido)));
    }
    let (con_acg, perfil) = (perfil.contenido == 2, perfil.bytes.to_vec());
    let mut t = Tabla(vec![0; LARGO]);

    let vddc = tensiones(p, 62, 8)?;
    let vddmem = tensiones(p, 64, 4)?;
    let soc = niveles(p, 54)?;
    let dcef = niveles(p, 60)?;
    let pixel = niveles(p, 80)?;
    let pantalla = niveles(p, 82)?;
    let phy = niveles(p, 84)?;

    limites(&mut t, p)?;
    let (telemetria, paso_vid, psi0, psi1) = regulador(Datos(&tensiones_bios))?;
    t.u8(66, paso_vid);
    // Los modos de tensión: gráficos, SoC, memoria, UVD, VCE, MP0 y pantalla.
    for i in 0..7 {
        t.u8(432 + i, u32::from(p.u8(41 + i)?));
    }
    let ulv = p.u16(31)?;
    if ulv != 0 {
        t.u8(52, u32::from(ulv));
        t.u8(53, u32::from(p.u16(33)?));
        t.u8(54, u32::from(p.u16(35)?));
        t.u8(55, u32::from(p.u16(37)?));
        t.u8(68, psi0);
        t.u8(69, psi1);
    }

    pcie(&mut t, p, atom, regs)?;
    graficos(&mut t, p, atom, regs)?;

    let soc_e = escalones(&soc);
    for i in 0..8 {
        let n = escalon(&soc_e, i)?;
        t.u8(168 + i, did(atom, regs, n.reloj)?);
        t.u8(176 + i, u32::from(n.tension));
    }

    memoria(&mut t, p, atom, regs, &vddmem)?;

    for i in 0..8 {
        t.u8(56 + i, vid(escalon(&vddc, i)?));
    }
    // DCEF, pantalla, píxel y PHY, en ese orden.
    for (reloj, lista) in [&dcef, &pantalla, &pixel, &phy].into_iter().enumerate() {
        for i in 0..8 {
            let n = escalon(lista, i)?;
            let en = 240 + reloj * 32 + i * 4;
            t.u16(en, n.reloj / 100);
            t.u16(en + 2, vid(tension(&vddc, n.tension)?));
        }
    }

    video(&mut t, p, atom, regs)?;
    avfs(&mut t, Datos(&perfil), con_acg)?;

    // Los pines con que los reguladores avisan que se calientan.
    let placa = Datos(&smu);
    for (i, en) in [586, 587, 588, 589].into_iter().enumerate() {
        t.u8(en, u32::from(placa.u8(22 + i)?));
    }
    // Promedios de relojes y actividad: 10 % de 255.
    for en in 448..452 {
        t.u8(en, 25);
    }
    let ventilador = ventilador(&mut t, p)?;

    let firmware = Datos(&firmware);
    Ok(Armada {
        potencia: u32::from(u16::from_le_bytes([t.0[0], t.0[1]])),
        tension_arranque: u32::from(firmware.u16(28)?),
        tabla: t.0,
        telemetria,
        ventilador,
    })
}

/// Consumo, corrientes, temperaturas y los buses de los sensores.
fn limites(t: &mut Tabla, p: Datos<'_>) -> R<()> {
    let en = usize::from(p.u16(72)?);
    if en == 0 {
        return Err(falta("el BIOS no trae los límites de consumo"));
    }
    let revision = p.u8(en)?;
    let w = |d: usize| p.u16(en + d).map(u32::from);
    t.u16(0, w(1)?);
    t.u16(2, w(7)?);
    t.u16(4, w(9)?);
    t.u16(8, w(13)?);
    t.u16(16, w(15)?);
    t.u16(18, w(17)?);
    t.u16(10, w(19)?);
    t.u16(12, w(21)?);
    t.u16(14, w(23)?);
    t.u16(20, w(25)?);
    t.u16(22, w(27)?.saturating_mul(256));
    let b = |d: usize| p.u8(en + d).map(u32::from);
    // Direcciones: líquido 1 y 2, regulador y PLX; después sus líneas SCL, SDA.
    if revision == 5 {
        t.u8(28, b(29)?);
        t.u8(29, b(30)?);
        t.u8(30, b(31)?);
        t.u8(31, b(32)?);
        for i in 0..6 {
            t.u8(44 + i, b(33 + i)?);
        }
        t.u16(6, w(39)?);
    } else {
        t.u8(28, b(29)?);
        t.u8(29, b(30)?);
        t.u8(30, b(32)?);
        t.u8(31, b(34)?);
        for (i, d) in [31, 33, 35].into_iter().enumerate() {
            let (scl, sda) = lineas(b(d)?);
            t.u8(44 + i * 2, scl);
            t.u8(45 + i * 2, sda);
        }
        t.u16(6, w(36)?);
    }
    Ok(())
}

/// Los pines SCL y SDA de una línea I2C de la placa.
fn lineas(linea: u32) -> (u32, u32) {
    match linea {
        0x90 => (1, 0),
        0x91 => (3, 2),
        0x92 => (5, 4),
        0x93 => (66, 65),
        0x94 => (0x49, 0x48),
        0x95 => (0x4b, 0x4a),
        0x96 => (41, 40),
        0x97 => (0x4d, 0x4c),
        _ => (0, 0),
    }
}

/// Del regulador de tensión del chip: telemetría, paso máximo y sus dos modos
/// de ahorro.
fn regulador(v: Datos<'_>) -> R<(u32, u32, u32, u32)> {
    const DEL_CHIP: u8 = 1;
    const SVID2: u8 = 7;
    let largo = usize::from(v.u16(0)?);
    let mut en = 4;
    while en + 4 <= largo {
        let mide = usize::from(v.u16(en + 2)?);
        if mide < 4 {
            break;
        }
        if v.u8(en)? == DEL_CHIP && v.u8(en + 1)? == SVID2 {
            let psi1 = u32::from(v.u8(en + 4)? >> 5 & 1);
            let psi0 = u32::from(v.u8(en + 6)? & 1);
            let paso = u32::from(v.u8(en + 7)?);
            let telemetria = u32::from(v.u8(en + 9)?) << 8 | u32::from(v.u8(en + 8)?);
            return Ok((telemetria, paso, psi0, psi1));
        }
        en += mide;
    }
    Err(falta("el BIOS no describe el regulador de tensión"))
}

fn pcie(t: &mut Tabla, p: Datos<'_>, atom: &mut Atom, regs: &dyn Registros) -> R<()> {
    let (_, en, n) = subtabla(p, 78, 8)?;
    for i in 0..2 {
        let e = en + i.min(n - 1) * 6;
        let ancho = match p.u8(e + 5)? {
            1 => 1,
            2 => 2,
            4 => 3,
            8 => 4,
            12 => 5,
            16 => 6,
            _ => 0,
        };
        t.u8(536 + i, u32::from(p.u8(e + 4)?));
        t.u8(538 + i, ancho);
        t.u8(540 + i, did(atom, regs, p.u32(e)?)?);
    }
    Ok(())
}

/// Los relojes de gráficos: sus escalones y lo que cada entrada del BIOS dice
/// del estirador de reloj y de su corrimiento de tensión.
fn graficos(t: &mut Tabla, p: Datos<'_>, atom: &mut Atom, regs: &dyn Registros) -> R<()> {
    let (revision, en, n) = subtabla(p, 58, 8)?;
    let paso = match revision {
        0 => 9,
        1 => 13,
        v => return Err(falta(&format!("relojes de gráficos de revisión {v}"))),
    };
    let mut lista = Vec::new();
    for i in 0..n {
        let e = en + i * paso;
        lista.push(Nivel { reloj: p.u32(e)?, tension: p.u8(e + 4)? });
        let cks = p.u16(e + 5)?;
        t.u8(516 + i, u32::from(cks & 0x8000 == 0));
        t.u8(524 + i, u32::from(cks & 0x7f) * 100 / 625);
        t.u8(664 + i, vid(u16::from(p.u8(e + 7)?)));
    }
    let lista = escalones(&lista);
    for i in 0..8 {
        let n = escalon(&lista, i)?;
        let d = divisores(atom, regs, RELOJ_GRAFICOS, n.reloj)?;
        let donde = 72 + i * 12;
        t.u32(donde, d.multiplicador);
        t.u32(donde + 4, d.disperso);
        t.u16(donde + 8, d.paso);
        t.u8(donde + 10, d.dispersion);
        t.u8(donde + 11, d.did);
        t.u32(756 + i * 4, n.reloj / 100);
    }
    t.u16(440, u32::from(p.u16(39)?));
    Ok(())
}

fn memoria(t: &mut Tabla, p: Datos<'_>, atom: &mut Atom, regs: &dyn Registros, vddmem: &[u16]) -> R<()> {
    let (_, en, n) = subtabla(p, 56, 4)?;
    let mut lista = Vec::new();
    let mut tensiones_de_memoria = Vec::new();
    for i in 0..n {
        let e = en + i * 7;
        let reloj = p.u32(e)?;
        if lista.last().is_none_or(|a: &Nivel| a.reloj < reloj) {
            lista.push(Nivel { reloj, tension: p.u8(e + 4)? });
            tensiones_de_memoria.push(tension(vddmem, p.u8(e + 5)?)?);
        }
    }
    for i in 0..4 {
        let n = escalon(&lista, i)?;
        let d = divisores(atom, regs, RELOJ_DE_MEMORIA, n.reloj)?;
        let donde = 456 + i * 12;
        t.u32(donde, d.multiplicador);
        t.u8(donde + 11, d.did);
        t.u8(452 + i, vid(escalon(&tensiones_de_memoria, i)?));
        t.u8(504 + i, u32::from(n.tension));
    }
    let v = regs.leer(Bloque::Df, 0, DF_REPARTO);
    let reparto = v >> 4 & 0xf;
    let canales = CANALES.get(reparto as usize).copied().filter(|c| *c != 0 && v != u32::MAX);
    let canales = canales.ok_or_else(|| falta(&format!("no se sabe cuántos canales de memoria hay ({v:#x})")))?;
    t.u16(512, reparto);
    t.u16(514, ANCHO_HBM * canales);
    Ok(())
}

/// Los relojes de UVD y VCE.
fn video(t: &mut Tabla, p: Datos<'_>, atom: &mut Atom, regs: &dyn Registros) -> R<()> {
    let (_, en, n) = subtabla(p, 66, 8)?;
    let mut lista = Vec::new();
    for i in 0..n {
        let e = en + i * 17;
        lista.push((p.u8(e)?, p.u32(e + 1)?, p.u32(e + 5)?, p.u32(e + 9)?));
    }
    for i in 0..8 {
        let (tension, dclk, vclk, eclk) = escalon(&lista, i)?;
        t.u8(184 + i, did(atom, regs, vclk)?);
        t.u8(192 + i, did(atom, regs, dclk)?);
        t.u8(200 + i, u32::from(tension));
        t.u8(208 + i, did(atom, regs, eclk)?);
        t.u8(216 + i, u32::from(tension));
    }
    Ok(())
}

/// Una curva: tres coeficientes seguidos en el perfil y sus corrimientos.
fn curva(t: &mut Tabla, en: usize, f: Datos<'_>, desde: usize, corrimientos: [u32; 3]) -> R<()> {
    for (i, c) in corrimientos.into_iter().enumerate() {
        t.u32(en + i * 4, f.u32(desde + i * 4)?);
        t.u8(en + 12 + i, c);
    }
    Ok(())
}

/// El ajuste de tensión según la calidad de este chip (AVFS y ACG).
fn avfs(t: &mut Tabla, f: Datos<'_>, con_acg: bool) -> R<()> {
    // Tensiones mínima y máxima, en mV.
    t.u8(64, vid(f.u32(8)? as u16));
    t.u8(65, vid(f.u32(4)? as u16));
    for i in 0..3 {
        t.u32(672 + i * 4, f.u32(12 + i * 4)?);
    }
    t.u16(684, u32::from(f.u16(24)?));
    t.u16(686, u32::from(f.u16(26)?));
    t.u16(688, u32::from(f.u16(24)?));
    t.u16(690, u32::from(f.u16(84)?));
    curva(t, 600, f, 42, [20, 20, 20])?;
    curva(t, 616, f, 30, [20, 20, 20])?;
    curva(t, 632, f, 66, [24, 12, 0])?;
    curva(t, 648, f, 54, [24, 12, 0])?;
    // Del reloj de cada salida de pantalla al de gráficos que la sostiene.
    // En la tabla: DCEF, pantalla, píxel y PHY.
    for (i, desde) in [112, 88, 100, 124].into_iter().enumerate() {
        curva(t, 368 + i * 16, f, desde, [24, 12, 12])?;
    }
    if con_acg {
        curva(t, 724, f, 136, [20, 20, 20])?;
        curva(t, 740, f, 148, [24, 12, 0])?;
    } else {
        // Sin ACG en el perfil, sus curvas quedan en cero con sus corrimientos.
        for (en, corrimientos) in [(724, [20, 20, 20]), (740, [24, 12, 0])] {
            for (i, c) in corrimientos.into_iter().enumerate() {
                t.u8(en + 12 + i, c);
            }
        }
    }
    t.u8(596, u32::from(f.u8(81)?));
    t.u8(597, u32::from(f.u8(83)?));
    Ok(())
}

/// La curva del ventilador automático que trae la placa. Sin ventilador o sin
/// tabla, `None`.
fn ventilador(t: &mut Tabla, p: Datos<'_>) -> R<Option<u32>> {
    let termico = usize::from(p.u16(52)?);
    const SIN_VENTILADOR: u8 = 0x80;
    let en = usize::from(p.u16(50)?);
    if en == 0 || (termico != 0 && p.u8(termico + 4)? & SIN_VENTILADOR != 0) {
        return Ok(None);
    }
    let revision = p.u8(en)?;
    let w = |d: usize| p.u16(en + d).map(u32::from);
    // Dónde empiezan el límite acústico, la temperatura y las ganancias.
    let (maximo, frenado, acustico, objetivo, pwm, reloj, ganancias) = match revision {
        10 => (w(3)?, w(5)?, w(7)?, w(9)?, w(11)?, w(13)?, 15),
        0xb.. => (u32::from(p.u8(en + 34)?) * 100, w(5)?, w(3)?, w(7)?, w(9)?, w(11)?, 13),
        v => return Err(falta(&format!("ventilador de revisión {v}"))),
    };
    t.u16(562, pwm.saturating_mul(255) / 100);
    t.u16(564, acustico);
    t.u16(566, frenado);
    t.u16(568, maximo);
    t.u16(570, objetivo);
    t.u16(572, reloj);
    for i in 0..7 {
        t.u16(548 + i * 2, w(ganancias + i * 2)?);
    }
    let cero = ganancias + 14;
    t.u16(574, u32::from(p.u8(en + cero)?));
    t.u16(544, w(cero + 1)?);
    t.u16(546, w(cero + 3)?);
    Ok(Some(objetivo))
}
