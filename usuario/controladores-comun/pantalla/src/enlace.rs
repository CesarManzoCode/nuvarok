//! El enlace DisplayPort de 8b/10b (1.x, eDP y los modos de siempre de 2.x):
//! qué admite el monitor, cuánto cabe, cómo se entrena y si sigue sano. El
//! módulo pone el lado de la gráfica (`Transmisor`). Fuentes: I-073.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera};

use crate::canal_aux::{self, Aux};

/// Registros del monitor que se usan aquí.
mod dpcd {
    pub const CAPACIDADES: u32 = 0x000;
    pub const VELOCIDADES_EDP: u32 = 0x010;
    pub const MST: u32 = 0x021;
    pub const DSC: u32 = 0x060;
    pub const PUERTOS_BAJADA: u32 = 0x080;
    pub const FEC: u32 = 0x090;
    pub const VELOCIDAD: u32 = 0x100;
    pub const CARRILES: u32 = 0x101;
    pub const PATRON: u32 = 0x102;
    pub const AJUSTE: u32 = 0x103;
    pub const ENSANCHADO: u32 = 0x107;
    pub const CONFIGURACION_EDP: u32 = 0x10a;
    pub const INDICE_VELOCIDAD: u32 = 0x115;
    pub const FEC_LISTO: u32 = 0x120;
    pub const DSC_ENCENDER: u32 = 0x160;
    pub const AVISOS: u32 = 0x200;
    pub const ESTADO: u32 = 0x202;
    pub const ENERGIA: u32 = 0x600;
    pub const CAPACIDADES_EXTENDIDAS: u32 = 0x2200;
}

/// Una velocidad de enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Velocidad {
    /// Reloj de símbolo: un byte por carril y ciclo (270 000 a 2,7 Gb/s).
    pub simbolo_khz: u32,
    /// Lugar en la tabla de un eDP que da las suyas; `None`, una de las cuatro
    /// de la norma.
    pub indice: Option<u8>,
}

impl Velocidad {
    /// Las cuatro de la norma, de mayor a menor (8,1, 5,4, 2,7 y 1,62 Gb/s).
    pub const NORMA: [Velocidad; 4] = [
        Velocidad { simbolo_khz: 810_000, indice: None },
        Velocidad { simbolo_khz: 540_000, indice: None },
        Velocidad { simbolo_khz: 270_000, indice: None },
        Velocidad { simbolo_khz: 162_000, indice: None },
    ];

    /// El código de `LINK_BW_SET`, en pasos de 0,27 Gb/s.
    pub fn codigo(&self) -> u8 {
        (self.simbolo_khz / 27_000).min(255) as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enlace {
    pub carriles: u8,
    pub velocidad: Velocidad,
    /// Con corrección de errores: la pide DSC en un monitor externo.
    pub fec: bool,
}

impl Enlace {
    /// Lo que lleva de datos, en kbit/s, quitado el ensanchado del reloj (0,6 %)
    /// y lo que ocupa la corrección de errores (2,4 %).
    pub fn capacidad_kbps(&self) -> u64 {
        let bruto = u64::from(self.velocidad.simbolo_khz) * 8 * u64::from(self.carriles);
        let sobra = 1_006_000 + if self.fec { 24_016 } else { 0 };
        bruto * 1_000_000 / sobra
    }

    /// Cabe un modo con `bpp_16` dieciseisavos de bit por píxel.
    pub fn alcanza(&self, pixel_khz: u32, bpp_16: u32) -> bool {
        u64::from(pixel_khz) * u64::from(bpp_16) <= self.capacidad_kbps() * 16
    }

    /// M y N del reloj del flujo respecto del de símbolo, con N = 0x8000.
    pub fn mn(&self, pixel_khz: u32) -> (u32, u32) {
        const N: u32 = 0x8000;
        let m = u64::from(pixel_khz) * u64::from(N) / u64::from(self.velocidad.simbolo_khz.max(1));
        (u32::try_from(m).unwrap_or(u32::MAX), N)
    }
}

/// Lo que cuelga de un monitor o adaptador que tiene salida (0x080).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bajada {
    DisplayPort,
    /// Reloj de píxel máximo, en kHz; 0 si no lo dice.
    Vga { maximo_khz: u32 },
    /// Reloj TMDS máximo, en kHz; 0 si no lo dice.
    Dvi { maximo_khz: u32 },
    Hdmi { maximo_khz: u32 },
    Otra(u8),
}

/// Lo que dice el monitor de sí mismo.
#[derive(Clone, Debug)]
pub struct Capacidades {
    /// 0x12 es 1.2.
    pub revision: u8,
    pub carriles: u8,
    /// De mayor a menor.
    pub velocidades: Vec<Velocidad>,
    pub mejorado: bool,
    pub patron3: bool,
    pub patron4: bool,
    pub ensanchado: bool,
    pub fec: bool,
    pub mst: bool,
    /// Puede ignorar los tiempos del flujo: frecuencia variable.
    pub variable: bool,
    pub bajada: Option<Bajada>,
    /// El byte 0x00d: qué tiene de eDP.
    pub edp: u8,
    /// Los registros 0x060 a 0x06f, si comprime.
    pub dsc: Option<[u8; 16]>,
    /// Pausa que pide entre lecturas del entrenamiento, en us; 0, la normal.
    pausa_us: u64,
}

impl Capacidades {
    /// `edp` si el conector es de un panel interno.
    pub fn leer(aux: &mut dyn Aux, edp: bool) -> Result<Capacidades, Fallo> {
        let mut v = [0u8; 16];
        canal_aux::leer(aux, dpcd::CAPACIDADES, &mut v)?;
        // Desde 1.3 lo verdadero está en la zona extendida.
        if v[0xe] & 0x80 != 0 {
            let mut e = [0u8; 16];
            if canal_aux::leer(aux, dpcd::CAPACIDADES_EXTENDIDAS, &mut e).is_ok() && e[0] >= v[0] {
                v = e;
            }
        }
        let carriles = v[2] & 0x1f;
        if v[0] < 0x10 || !matches!(carriles, 1 | 2 | 4) {
            return Err(Fallo::protocolo(format!("el monitor DisplayPort declara algo sin sentido: {:02x?}", v)));
        }
        let mut velocidades = Vec::new();
        if edp && v[0] >= 0x13 {
            let mut t = [0u8; 16];
            if canal_aux::leer(aux, dpcd::VELOCIDADES_EDP, &mut t).is_ok() {
                for (i, par) in t.chunks_exact(2).enumerate() {
                    // En pasos de 200 kHz de la velocidad del cable.
                    let paso = u32::from(u16::from_le_bytes([par[0], par[1]]));
                    if paso == 0 {
                        break;
                    }
                    velocidades.push(Velocidad { simbolo_khz: paso * 20, indice: Some(i as u8) });
                }
            }
        }
        if velocidades.is_empty() {
            velocidades.extend(Velocidad::NORMA.iter().filter(|x| x.codigo() <= v[1]));
        }
        if velocidades.is_empty() {
            return Err(Fallo::protocolo(format!("el monitor DisplayPort declara una velocidad que no existe: {:02x?}", v)));
        }
        velocidades.sort_unstable_by(|a, b| b.cmp(a));
        let desde_12 = v[0] >= 0x12;
        let desde_14 = v[0] >= 0x14;
        let bajada = if v[5] & 1 != 0 { Some(leer_bajada(aux, v[5])?) } else { None };
        let mut dsc = [0u8; 16];
        if desde_14 || edp {
            // Un monitor viejo puede rechazar la zona: es que no comprime.
            let _ = canal_aux::leer(aux, dpcd::DSC, &mut dsc);
        }
        Ok(Capacidades {
            revision: v[0],
            carriles,
            velocidades,
            mejorado: v[2] & 0x80 != 0,
            patron3: v[2] & 0x40 != 0,
            patron4: v[3] & 0x80 != 0,
            ensanchado: v[3] & 1 != 0,
            fec: desde_14 && primer_bit(aux, dpcd::FEC),
            mst: desde_12 && primer_bit(aux, dpcd::MST),
            variable: v[7] & 0x40 != 0,
            bajada,
            edp: if edp { v[0xd] } else { 0 },
            dsc: (dsc[0] & 1 != 0).then_some(dsc),
            pausa_us: u64::from((v[0xe] & 0x7f).min(4)) * 4_000,
        })
    }

    pub fn describir(&self) -> String {
        format!(
            "DisplayPort {}.{}, {} carriles, {} Gb/s{}{}{}{}{}",
            self.revision >> 4,
            self.revision & 0xf,
            self.carriles,
            self.velocidades.first().map_or(0, |v| v.simbolo_khz) as f32 / 100_000.0,
            if self.mst { ", MST" } else { "" },
            if self.fec { ", FEC" } else { "" },
            if self.dsc.is_some() { ", DSC" } else { "" },
            if self.variable { ", frecuencia variable" } else { "" },
            self.bajada.map_or(String::new(), |b| format!(", con salida {:?}", b)),
        )
    }
}

fn primer_bit(aux: &mut dyn Aux, registro: u32) -> bool {
    canal_aux::leer_uno(aux, registro).is_ok_and(|b| b & 1 != 0)
}

fn leer_bajada(aux: &mut dyn Aux, presente: u8) -> Result<Bajada, Fallo> {
    // Con detalle son 4 bytes por puerto; sin él, uno, y no dice máximos.
    let detalle = presente & 1 << 4 != 0;
    let mut p = [0u8; 4];
    canal_aux::leer(aux, dpcd::PUERTOS_BAJADA, if detalle { &mut p } else { &mut p[..1] })?;
    let maximo = u32::from(p[1]);
    Ok(match p[0] & 7 {
        0 => Bajada::DisplayPort,
        1 => Bajada::Vga { maximo_khz: maximo * 8_000 },
        2 => Bajada::Dvi { maximo_khz: maximo * 2_500 },
        3 | 5 => Bajada::Hdmi { maximo_khz: maximo * 2_500 },
        otra => Bajada::Otra(otra),
    })
}

/// Qué se manda por los carriles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Patron {
    /// De entrenamiento, 1 a 4.
    Entrenar(u8),
    /// Símbolos normales, con el entramado mejorado o no.
    Normal { mejorado: bool },
}

/// El ajuste eléctrico de un carril, de 0 a 3 cada cosa.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ajuste {
    pub voltaje: u8,
    pub preenfasis: u8,
}

/// Hasta dónde llega la gráfica.
#[derive(Clone, Debug)]
pub struct Limites {
    pub carriles: u8,
    /// El reloj de símbolo más alto, en kHz.
    pub simbolo_khz: u32,
    pub voltaje: u8,
    pub preenfasis: u8,
    pub patron3: bool,
    pub patron4: bool,
}

/// El lado de la gráfica de un enlace. Cada función deja hecho lo que dice
/// cuando vuelve.
pub trait Transmisor {
    fn limites(&self) -> Limites;
    /// Enciende los carriles a esa velocidad, sin mandar nada todavía.
    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo>;
    fn patron(&mut self, enlace: &Enlace, patron: Patron) -> Result<(), Fallo>;
    /// Un ajuste por carril encendido.
    fn ajustar(&mut self, enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo>;
    fn apagar(&mut self) -> Result<(), Fallo>;
}

/// Despierta al monitor. Va antes de entrenar.
pub fn despertar(aux: &mut dyn Aux) -> Result<(), Fallo> {
    canal_aux::escribir(aux, dpcd::ENERGIA, &[1])?;
    espera::pausa_ms(1);
    Ok(())
}

/// Lo deja dormido; sigue avisando que está enchufado.
pub fn dormir(aux: &mut dyn Aux) -> Result<(), Fallo> {
    canal_aux::escribir(aux, dpcd::ENERGIA, &[2])
}

/// Los enlaces que alcanzan para un modo, en el orden en que conviene probar:
/// con más carriles primero y, con los mismos, de más rápido a más lento.
pub fn candidatos(c: &Capacidades, l: &Limites, pixel_khz: u32, bpp_16: u32, fec: bool) -> Vec<Enlace> {
    let mut lista = Vec::new();
    for carriles in [4u8, 2, 1] {
        for &velocidad in &c.velocidades {
            let e = Enlace { carriles, velocidad, fec: fec && c.fec };
            if carriles <= c.carriles.min(l.carriles) && velocidad.simbolo_khz <= l.simbolo_khz && e.alcanza(pixel_khz, bpp_16) {
                lista.push(e);
            }
        }
    }
    lista
}

/// Enciende el enlace y lo entrena, con el primero de `candidatos` que
/// funcione. Si ninguno, el transmisor queda apagado y el fallo dice cómo
/// terminó cada uno.
pub fn entrenar(
    aux: &mut dyn Aux,
    t: &mut dyn Transmisor,
    c: &Capacidades,
    pixel_khz: u32,
    bpp_16: u32,
    fec: bool,
) -> Result<Enlace, Fallo> {
    let lista = candidatos(c, &t.limites(), pixel_khz, bpp_16, fec);
    if lista.is_empty() {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("ningún enlace alcanza para {} kHz a {}/16 bits por píxel: {}", pixel_khz, bpp_16, c.describir()),
        ));
    }
    despertar(aux)?;
    let mut fallos = String::new();
    for e in lista {
        match entrenar_uno(aux, t, c, &e) {
            Ok(()) => return Ok(e),
            Err(f) => {
                fallos.push_str(&format!("\n{} carriles a {} kHz: {}", e.carriles, e.velocidad.simbolo_khz, f));
                let _ = canal_aux::escribir(aux, dpcd::PATRON, &[0]);
                t.apagar()?;
                if f.causa == Causa::Ausente {
                    break;
                }
            }
        }
    }
    Err(Fallo::protocolo(format!("el enlace DisplayPort no entrenó:{}", fallos)))
}

/// Entrena con un enlace ya elegido (para volver a uno que se perdió).
pub fn entrenar_uno(aux: &mut dyn Aux, t: &mut dyn Transmisor, c: &Capacidades, e: &Enlace) -> Result<(), Fallo> {
    let l = t.limites();
    let n = usize::from(e.carriles.min(4));
    // El orden es de la norma: el FEC se anuncia antes de entrenar.
    if c.fec {
        canal_aux::escribir(aux, dpcd::FEC_LISTO, &[u8::from(e.fec)])?;
    }
    t.encender(e)?;
    let ensanchado = if c.ensanchado { 1 << 4 } else { 0 };
    canal_aux::escribir(aux, dpcd::ENSANCHADO, &[ensanchado, 1])?;
    if c.edp & 1 != 0 {
        canal_aux::cambiar(aux, dpcd::CONFIGURACION_EDP, 1, 1)?;
    }
    let carriles = e.carriles | u8::from(c.mejorado) << 7;
    match e.velocidad.indice {
        Some(i) => {
            canal_aux::escribir(aux, dpcd::VELOCIDAD, &[0])?;
            canal_aux::escribir(aux, dpcd::CARRILES, &[carriles])?;
            canal_aux::escribir(aux, dpcd::INDICE_VELOCIDAD, &[i & 7])?;
        }
        None => canal_aux::escribir(aux, dpcd::VELOCIDAD, &[e.velocidad.codigo(), carriles])?,
    }

    // Primera parte: que el monitor enganche el reloj de cada carril.
    let mut ajuste = [Ajuste::default(); 4];
    t.patron(e, Patron::Entrenar(1))?;
    t.ajustar(e, &ajuste[..n])?;
    canal_aux::escribir(aux, dpcd::PATRON, &[0x21])?;
    canal_aux::escribir(aux, dpcd::AJUSTE, &codificar(&ajuste, &l)[..n])?;
    let (mut iguales, mut vueltas) = (0, 0);
    loop {
        espera::pausa_us(if c.pausa_us == 0 { 100 } else { c.pausa_us });
        let estado = leer_estado(aux)?;
        if (0..n).all(|k| carril(&estado, k) & 1 != 0) {
            break;
        }
        let en_tope = ajuste[..n].iter().all(|a| a.voltaje >= l.voltaje.min(3));
        let nuevo = pedido(&estado, &l);
        iguales = if (0..n).all(|k| nuevo[k].voltaje == ajuste[k].voltaje) { iguales + 1 } else { 0 };
        vueltas += 1;
        if en_tope || iguales >= 5 || vueltas >= 20 {
            return Err(Fallo::protocolo(format!("sin reloj: estado {:02x?}, ajuste {:?}", estado, &ajuste[..n])));
        }
        ajuste = nuevo;
        t.ajustar(e, &ajuste[..n])?;
        canal_aux::escribir(aux, dpcd::AJUSTE, &codificar(&ajuste, &l)[..n])?;
    }

    // Segunda parte: ecualizar y alinear los carriles. El patrón 4 va aleatorizado.
    let (cual, codigo) = if c.patron4 && l.patron4 {
        (4, 0x07)
    } else if c.patron3 && l.patron3 {
        (3, 0x23)
    } else {
        (2, 0x22)
    };
    t.patron(e, Patron::Entrenar(cual))?;
    canal_aux::escribir(aux, dpcd::PATRON, &[codigo])?;
    let mut estado = [0u8; 6];
    for _ in 0..6 {
        espera::pausa_us(if c.pausa_us == 0 { 400 } else { c.pausa_us });
        estado = leer_estado(aux)?;
        if !(0..n).all(|k| carril(&estado, k) & 1 != 0) {
            return Err(Fallo::protocolo(format!("perdió el reloj al ecualizar: estado {:02x?}", estado)));
        }
        if entero(&estado, n) {
            canal_aux::escribir(aux, dpcd::PATRON, &[0])?;
            return t.patron(e, Patron::Normal { mejorado: c.mejorado });
        }
        ajuste = pedido(&estado, &l);
        t.ajustar(e, &ajuste[..n])?;
        canal_aux::escribir(aux, dpcd::AJUSTE, &codificar(&ajuste, &l)[..n])?;
    }
    Err(Fallo::protocolo(format!("no ecualizó: estado {:02x?}, ajuste {:?}", estado, &ajuste[..n])))
}

fn leer_estado(aux: &mut dyn Aux) -> Result<[u8; 6], Fallo> {
    let mut e = [0u8; 6];
    canal_aux::leer(aux, dpcd::ESTADO, &mut e)?;
    Ok(e)
}

/// Los cuatro bits del carril `k` (0 a 3) en dos bytes: reloj, ecualizado y
/// símbolos en el estado; voltaje y preénfasis en lo que pide.
fn carril(bytes: &[u8], k: usize) -> u8 {
    bytes.get(k / 2).map_or(0, |b| b >> (4 * (k % 2)) & 0xf)
}

fn entero(estado: &[u8; 6], n: usize) -> bool {
    estado[2] & 1 != 0 && (0..n).all(|k| carril(estado, k) & 7 == 7)
}

/// Lo que pide el monitor para cada carril, hasta donde llega la gráfica. El
/// voltaje y el preénfasis juntos no pasan de 3.
fn pedido(estado: &[u8; 6], l: &Limites) -> [Ajuste; 4] {
    core::array::from_fn(|k| {
        let v = carril(&estado[4..], k);
        let voltaje = (v & 3).min(l.voltaje).min(3);
        Ajuste { voltaje, preenfasis: (v >> 2).min(l.preenfasis).min(3 - voltaje) }
    })
}

/// Como se le dicen al monitor, con las marcas de que ya no pueden subir.
fn codificar(ajuste: &[Ajuste; 4], l: &Limites) -> [u8; 4] {
    ajuste.map(|a| {
        let voltaje_tope = a.voltaje >= l.voltaje.min(3);
        let preenfasis_tope = a.preenfasis >= l.preenfasis.min(3) || a.voltaje + a.preenfasis >= 3;
        a.voltaje & 3 | u8::from(voltaje_tope) << 2 | (a.preenfasis & 3) << 3 | u8::from(preenfasis_tope) << 5
    })
}

/// El enlace sigue entrenado, según el monitor. Si no, hay que entrenarlo otra vez.
pub fn sano(aux: &mut dyn Aux, e: &Enlace) -> Result<(), Fallo> {
    let estado = leer_estado(aux)?;
    if entero(&estado, usize::from(e.carriles.min(4))) {
        return Ok(());
    }
    Err(Fallo::protocolo(format!("el monitor perdió el enlace {:?}: estado {:02x?}", e, estado)))
}

/// Frecuencia variable: que el monitor ignore los tiempos verticales del flujo
/// y siga el blanqueo que le llegue. Solo con `Capacidades::variable`.
pub fn variable(aux: &mut dyn Aux, si: bool) -> Result<(), Fallo> {
    canal_aux::cambiar(aux, dpcd::ENSANCHADO, 1 << 7, u8::from(si) << 7)
}

/// Enciende el descompresor del monitor; los parámetros van con el flujo
/// (`dsc::Parametros::pps`).
pub fn descomprimir(aux: &mut dyn Aux, si: bool) -> Result<(), Fallo> {
    canal_aux::cambiar(aux, dpcd::DSC_ENCENDER, 1, u8::from(si))
}

/// Por qué el monitor dio un pulso corto en su pin de presencia.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Avisos {
    /// Monitores que cuelgan, contándolo.
    pub monitores: u8,
    /// Los bits de 0x201: 1 prueba automática, 2 protección, 6 propio.
    pub motivos: u8,
}

/// Lee los avisos del monitor y se los da por recibidos. Después de un pulso
/// corto hay que mirar también `sano`. Con MST lo hace `mst::Red::atender`.
pub fn avisos(aux: &mut dyn Aux) -> Result<Avisos, Fallo> {
    let mut v = [0u8; 2];
    canal_aux::leer(aux, dpcd::AVISOS, &mut v)?;
    if v[1] != 0 {
        canal_aux::escribir(aux, dpcd::AVISOS + 1, &[v[1]])?;
    }
    Ok(Avisos { monitores: (v[0] & 0x80) >> 1 | v[0] & 0x3f, motivos: v[1] })
}
