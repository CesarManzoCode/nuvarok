//! Lo que se ve: qué cabeza alimenta cada conector, los cambios de modo, la
//! imagen, el puntero, el color, el brillo y el sonido por el cable; y lo que
//! dejó el firmware, para volver a ello.
//!
//! Un cambio de modo va en dos tandas, cada una con su supervisor: primero se
//! sueltan las cabezas que cambian y después se encienden con lo nuevo. Si la
//! segunda falla, se vuelve a lo que había.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::interfaz::InfoPantalla;
use controlador::familias::video::{
    AudioMonitor, CambioPantalla, ClasePlano, Codificacion, Colorimetria, Cuando, Encender, Encendida, EstadoConector,
    EnPantalla, EstadoPlano, FormaCursor, Formato, FormatoPixel, Gama, Giro, MetadatosHdr, MezclaPlano, Modo, Senal,
    Superficie, TipoSenal, Transferencia, Zona2d,
};
use controlador::{Causa, Fallo, espera};
use pantalla::canal_aux::{self, Aux};
use pantalla::ddc;
use pantalla::edid::{self, Edid};
use pantalla::enlace::{self, Capacidades, Enlace, Limites};
use pantalla::infoframe;
use pantalla::panel::Brillo;

use crate::bios::dcb::{Salida, TipoSalida, funcion};
use crate::bus;
use crate::canal::Generacion;
use crate::chip::Familia;
use crate::conectores::{self, Conector};
use crate::dp;
use crate::ramas::Ramas;
use crate::mem;
use crate::modo::{Canales, Capa, Color, Encaje, Imagen, MatrizColor, PUNTERO_MAXIMO, Tiempos, formato};
use crate::motor;
use crate::sor::{self, Sor};
use crate::soporte::Soporte;
use crate::supervisor::{self, Cambio, Conexion, Plan};

/// Un búfer del módulo visto como imagen.
#[derive(Clone, Copy)]
pub struct Bufer {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    /// `None`: bytes sin forma.
    pub formato: Option<Formato>,
}

pub type Bufers<'a> = &'a dyn Fn(u32) -> Result<Bufer, Fallo>;

/// Una cabeza que el módulo encendió.
#[derive(Clone)]
struct Activa {
    conector: u32,
    conexion: Conexion,
    modo: Modo,
    tiempos: Tiempos,
    senal: TipoSenal,
    bits: u8,
    color: Color,
    colorimetria: Colorimetria,
    hdr: Option<MetadatosHdr>,
    dp: Option<(Enlace, bool)>,
    /// El búfer (0 si es la del firmware) y su imagen.
    imagen: Option<(u32, Imagen)>,
    /// Recorte y escalado de esa imagen; `None` si va tal cual.
    encaje: Option<Encaje>,
    matriz: Option<MatrizColor>,
    /// El plano superpuesto: su búfer y cómo va.
    superpuesto: Option<(u32, Capa)>,
    cursor: Option<FormaCursor>,
    posicion: (i32, i32),
    gama: Option<Gama>,
    /// El EDID del monitor, si se leyó.
    monitor: Option<Vec<u8>>,
    sonido: bool,
}

/// Una cabeza como la dejó el firmware.
#[derive(Clone, Copy)]
struct Heredada {
    conector: u32,
    conexion: Conexion,
    modo: Modo,
    tiempos: Tiempos,
    imagen: Option<Imagen>,
}

/// Lo que hay que hacer para un conjunto de cambios.
struct Obra {
    nuevas: [Option<Activa>; 4],
    /// Cabezas que hay que soltar antes.
    soltar: u8,
    /// Cabezas que hay que encender.
    encender: u8,
    /// Cabezas cuya imagen, puntero o color cambian sin cambiar de modo.
    imagen: u8,
    superpuesto: u8,
    cursor: u8,
    color: u8,
}

pub struct Vista {
    pub conectores: Vec<Conector>,
    /// Los concentradores MST y sus monitores.
    ramas: Ramas,
    pub canales: Canales,
    activas: [Option<Activa>; 4],
    heredadas: [Option<Heredada>; 4],
    /// Cabezas heredadas que ya no muestran lo del firmware.
    tocadas: u8,
    brillos: BTreeMap<u32, Brillo>,
    vram_total: u64,
    /// La imagen del firmware en la VRAM, si se halló.
    firmware: Option<Imagen>,
}

fn argumento(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// El código de formato de la pantalla.
fn codigo(f: Formato) -> Result<u32, Fallo> {
    match f {
        Formato::Xrgb8888 | Formato::Argb8888 => Ok(formato::A8R8G8B8),
        Formato::Xbgr8888 | Formato::Abgr8888 => Ok(formato::A8B8G8R8),
        Formato::Rgb565 => Ok(formato::R5G6B5),
        Formato::Xrgb2101010 | Formato::Argb2101010 => Ok(formato::A2R10G10B10),
        Formato::Xbgr2101010 | Formato::Abgr2101010 => Ok(formato::A2B10G10R10),
        f => Err(Fallo::no_soportado(&format!("mostrar una superficie {f:?}"))),
    }
}

fn pixel_de(codigo: u32) -> Option<FormatoPixel> {
    match codigo {
        formato::A8R8G8B8 => Some(FormatoPixel::Xrgb8888),
        formato::A2R10G10B10 => Some(FormatoPixel::Xrgb2101010),
        _ => None,
    }
}

/// El mismo raster, con el reloj que el PLL redondea.
fn mismo_modo(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.h_total, a.v_total, a.entrelazado) == (b.ancho, b.alto, b.h_total, b.v_total, b.entrelazado)
        && a.reloj_khz.abs_diff(b.reloj_khz) <= a.reloj_khz / 200
}

/// La curva de color de 1024 puntos que pide la tabla, a partir de `g`.
fn curva(g: Option<&Gama>, i: usize) -> [u16; 3] {
    let Some(g) = g else {
        let v = (i.min(1023) * 65_535 / 1023) as u16;
        return [v; 3];
    };
    [&g.rojo, &g.verde, &g.azul].map(|c| {
        if c.len() < 2 {
            return (i.min(1023) * 65_535 / 1023) as u16;
        }
        // Lineal entre las dos entradas más cercanas.
        let donde = i.min(1023) as u64 * (c.len() as u64 - 1);
        let (n, resto) = ((donde / 1023) as usize, donde % 1023);
        let a = u64::from(c.get(n).copied().unwrap_or(u16::MAX));
        let b = u64::from(c.get(n + 1).copied().unwrap_or(a as u16));
        ((a * (1023 - resto) + b * resto) / 1023) as u16
    })
}

/// Lo que de un encaje pasa por el escalador: cambiarlo pide volver a encender.
fn escalado(a: &Activa) -> Option<((u32, u32), (u32, u32), (u32, u32))> {
    a.encaje.filter(|e| e.usa_escalador(&a.tiempos)).map(|e| (e.fuente, e.posicion, e.tamano))
}

/// La matriz de la familia (3×3, 32 bits de fracción) como la piden las clases.
fn matriz_de(m: &[i64; 9]) -> Result<MatrizColor, Fallo> {
    let mut salida = [0u32; 12];
    for (i, &v) in m.iter().enumerate() {
        // De 32 bits de fracción a 16, redondeando; en S3.16 va de -4 a 4.
        let c = v.saturating_add(0x8000) >> 16;
        if !(-0x4_0000..0x4_0000).contains(&c) {
            return Err(argumento("un coeficiente de la matriz de color está fuera de -4 a 4"));
        }
        if let Some(lugar) = salida.get_mut(i / 3 * 4 + i % 3) {
            *lugar = c as u32 & 0x7_ffff;
        }
    }
    Ok(salida)
}

/// El raster que la cabeza `h` tiene armado, leído de vuelta.
fn armado(s: &Soporte<'_>, generacion: Generacion, h: u8) -> Option<(Modo, Option<Imagen>)> {
    let (base, total, hz, salida, h_negativo, v_negativo) = match generacion {
        Generacion::NvDisplay => {
            let base = 0x68_8000 + usize::from(h) * 0x400;
            (base, base + 0x2064, base + 0x200c, base + 0x2004, 1u32 << 2, 1u32 << 3)
        }
        _ => {
            let base = 0x64_0000 + usize::from(h) * 0x300;
            (base, base + 0x414, base + 0x450, base + 0x404, 1u32 << 3, 1u32 << 4)
        }
    };
    let par = |d: usize| {
        let v = s.regs.leer32(d);
        (v & 0x7fff, (v >> 16) & 0x7fff)
    };
    let (h_total, v_total) = par(total);
    let (h_sinc, v_sinc) = par(total + 4);
    let (h_fin, v_fin) = par(total + 8);
    let (h_inicio, v_inicio) = par(total + 12);
    let ancho = h_inicio.checked_sub(h_fin)?;
    let alto = v_inicio.checked_sub(v_fin)?;
    let h_sinc_inicio = h_total.checked_sub(h_fin + 1)?;
    let v_sinc_inicio = v_total.checked_sub(v_fin + 1)?;
    let resultado = s.regs.leer32(salida);
    let modo = Modo {
        ancho,
        alto,
        reloj_khz: s.regs.leer32(hz) / 1000,
        h_total,
        h_sinc_inicio,
        h_sinc_fin: h_sinc_inicio + h_sinc + 1,
        v_total,
        v_sinc_inicio,
        v_sinc_fin: v_sinc_inicio + v_sinc + 1,
        h_positivo: resultado & h_negativo == 0,
        v_positivo: resultado & v_negativo == 0,
        ..Modo::default()
    };
    Tiempos::de(&modo).ok()?;
    // La imagen solo se sabe describir en EVO, donde la pone el núcleo.
    let imagen = (generacion != Generacion::NvDisplay)
        .then(|| {
            let desplazamiento = s.regs.leer32(base + 0x460);
            let (ancho, alto) = par(base + 0x468);
            let forma = s.regs.leer32(base + 0x46c);
            let parametros = s.regs.leer32(base + 0x470);
            let asa = s.regs.leer32(base + 0x474);
            (asa != 0 && forma & 1 << 24 != 0 && ancho != 0 && alto != 0).then(|| Imagen {
                direccion: u64::from(desplazamiento) << 8,
                ancho,
                alto,
                paso: ((forma >> 8) & 0x1fff) << 8,
                formato: (parametros >> 8) & 0xff,
            })
        })
        .flatten();
    Some((modo, imagen))
}

impl Vista {
    /// Lee los conectores y lo que está encendido; no toca la pantalla.
    pub fn nueva(s: &mut Soporte<'_>, canales: Canales, vram_total: u64) -> Vista {
        let conectores = conectores::leer(s.dcb, s.bios, s.avisos);
        let mut heredadas: [Option<Heredada>; 4] = [None; 4];
        let generacion = canales.generacion;
        for h in canales.recursos.cabezas().filter(|&h| h < 4) {
            let Some((analogica, n, protocolo)) = supervisor::armado(s, generacion, h) else { continue };
            let Some(conexion) = supervisor::salida_de(s, analogica, n, protocolo) else { continue };
            let Some(conector) = conectores.iter().find(|c| c.salidas.iter().any(|o| o.indice == conexion.salida.indice))
            else {
                continue;
            };
            let Some((modo, imagen)) = armado(s, generacion, h) else { continue };
            let Ok(tiempos) = Tiempos::de(&modo) else { continue };
            heredadas[usize::from(h)] = Some(Heredada { conector: conector.id, conexion, modo, tiempos, imagen });
        }
        let ramas = Ramas::nuevas(conectores.iter().map(|c| c.id).max().unwrap_or(0).saturating_add(1));
        Vista {
            conectores,
            ramas,
            canales,
            activas: [const { None }; 4],
            heredadas,
            tocadas: 0,
            brillos: BTreeMap::new(),
            vram_total,
            firmware: None,
        }
    }

    pub fn conector(&self, id: u32) -> Result<&Conector, Fallo> {
        self.conectores.iter().find(|c| c.id == id).ok_or_else(|| argumento(format!("no hay conector {id}")))
    }

    /// El conector de la placa por el que se llega a `id`: el mismo, o el del
    /// concentrador si es un monitor MST.
    fn fisico(&self, id: u32) -> Result<&Conector, Fallo> {
        self.conector(self.ramas.rama(id).map_or(id, |r| r.padre))
    }

    /// La cabeza que hoy alimenta al conector.
    fn cabeza_de(&self, id: u32) -> Option<u8> {
        (0..4u8).find(|&h| {
            let i = usize::from(h);
            match &self.activas[i] {
                Some(a) => a.conector == id,
                None => self.tocadas & (1 << h) == 0 && self.heredadas[i].is_some_and(|x| x.conector == id),
            }
        })
    }

    pub fn estados(&mut self, s: &mut Soporte<'_>) -> Vec<EstadoConector> {
        self.conectores
            .iter()
            .map(|c| EstadoConector {
                id: c.id,
                tipo: c.tipo,
                conectado: c.conectado(s.regs, s.chip),
                rama: None,
                brillo: c.panel(),
            })
            .chain(self.ramas.estados())
            .collect()
    }

    pub fn edid(&mut self, s: &mut Soporte<'_>, id: u32) -> Result<Vec<u8>, Fallo> {
        if let Some(padre) = self.ramas.rama(id).map(|r| r.padre) {
            let c = self.conector(padre)?.clone();
            return self.ramas.edid(s, &c, id);
        }
        let c = self.conector(id)?;
        if !c.panel() {
            return c.edid(s.regs, s.chip);
        }
        self.encender_panel(s, id)?;
        self.conector(id)?.edid(s.regs, s.chip)
    }

    pub fn i2c_monitor(
        &mut self,
        s: &mut Soporte<'_>,
        id: u32,
        direccion: u8,
        escribir: &[u8],
        leer: &mut [u8],
    ) -> Result<(), Fallo> {
        if let Some(padre) = self.ramas.rama(id).map(|r| r.padre) {
            let c = self.conector(padre)?.clone();
            return self.ramas.i2c(s, &c, id, direccion, escribir, leer);
        }
        let c = self.conector(id)?;
        if c.es_displayport(s.regs, s.chip)
            && let Some(mut aux) = c.aux(s.regs, s.chip)
        {
            return ddc::hablar(&mut canal_aux::DdcPorAux(&mut aux), direccion, escribir, leer);
        }
        let mut i2c = c.i2c(s.regs, s.chip).ok_or_else(|| Fallo::no_soportado("este conector no tiene I²C"))?;
        ddc::hablar(&mut i2c, direccion, escribir, leer)
    }

    pub fn encendidas(&self) -> Vec<Encendida> {
        let mut lista = Vec::new();
        for h in 0..4u8 {
            let i = usize::from(h);
            if let Some(a) = &self.activas[i] {
                let superficie = a.imagen.and_then(|(_, im)| {
                    Some(Superficie {
                        direccion: im.direccion,
                        ancho: im.ancho,
                        alto: im.alto,
                        paso: im.paso,
                        formato: pixel_de(im.formato)?,
                    })
                });
                lista.push(Encendida {
                    conector: a.conector,
                    modo: a.modo,
                    senal: a.senal,
                    reloj_khz: a.modo.reloj_khz,
                    superficie,
                });
            } else if self.tocadas & (1 << h) == 0
                && let Some(x) = &self.heredadas[i]
            {
                lista.push(Encendida {
                    conector: x.conector,
                    modo: x.modo,
                    senal: self.senal_de(&x.conexion.salida, None),
                    reloj_khz: x.modo.reloj_khz,
                    superficie: None,
                });
            }
        }
        lista
    }

    fn senal_de(&self, salida: &Salida, monitor: Option<&Edid>) -> TipoSenal {
        match salida.tipo {
            TipoSalida::Dp if self.conectores.iter().any(|c| c.panel() && c.salidas.iter().any(|o| o.indice == salida.indice)) => {
                TipoSenal::Panel
            }
            TipoSalida::Dp => TipoSenal::DisplayPort,
            TipoSalida::Lvds => TipoSenal::Panel,
            TipoSalida::Analogica => TipoSenal::Analogica,
            _ if salida.hdmi && monitor.is_some_and(Edid::es_hdmi) => TipoSenal::Hdmi,
            _ => TipoSenal::Dvi,
        }
    }

    // --- Armar un cambio ------------------------------------------------------------------

    /// La salida de la DCB con la que se llega al monitor del conector. En un
    /// DVI-I, la analógica si el monitor es analógico.
    fn elegir_salida(&self, s: &Soporte<'_>, c: &Conector, monitor: Option<&Edid>) -> Result<Salida, Fallo> {
        let analogico = match monitor {
            Some(m) => !m.digital,
            None => c.salida(TipoSalida::Analogica).is_some() && c.con_carga(s.regs),
        };
        let salida = if analogico && let Some(a) = c.salida(TipoSalida::Analogica) {
            Some(a)
        } else if c.panel() {
            c.salida(TipoSalida::Lvds).or_else(|| c.salida(TipoSalida::Dp))
        } else if c.es_displayport(s.regs, s.chip) {
            c.salida(TipoSalida::Dp)
        } else {
            c.salida(TipoSalida::Tmds).or_else(|| c.salida(TipoSalida::Analogica))
        };
        salida.copied().ok_or_else(|| Fallo::no_soportado(&format!("el conector {}: ninguna salida sirve", c.id)))
    }

    /// El SOR (o DAC) para la salida en la cabeza `h`, sin quitarle el suyo a
    /// las demás de `nuevas`.
    fn elegir_sor(
        &self,
        s: &Soporte<'_>,
        salida: &Salida,
        h: u8,
        nuevas: &[Option<Activa>; 4],
    ) -> Result<Sor, Fallo> {
        let ocupados = nuevas.iter().enumerate().filter(|&(i, _)| i != usize::from(h)).filter_map(|(_, a)| a.as_ref());
        let analogica = salida.tipo == TipoSalida::Analogica;
        let ocupados: Vec<u8> = ocupados
            .filter(|a| (a.conexion.salida.tipo == TipoSalida::Analogica) == analogica)
            .map(|a| a.conexion.codificador.id)
            .chain(
                (0..4u8)
                    .filter(|&o| o != h && self.tocadas & (1 << o) == 0 && nuevas[usize::from(o)].is_none())
                    .filter_map(|o| self.heredadas[usize::from(o)])
                    .filter(|x| (x.conexion.salida.tipo == TipoSalida::Analogica) == analogica)
                    .map(|x| x.conexion.codificador.id),
            )
            .collect();
        if salida.salidas_or == 0 {
            return Err(Fallo::protocolo("VBIOS: una salida sin codificador"));
        }
        let fijo = salida.salidas_or.trailing_zeros() as u8;
        let id = if analogica || s.chip.familia < Familia::Maxwell2 {
            (!ocupados.contains(&fijo)).then_some(fijo)
        } else {
            sor::ruta(s.regs, s.chip, salida.salidas_or, salida.enlaces)
                .map(|r| r.id)
                .filter(|id| !ocupados.contains(id))
                .or_else(|| self.canales.recursos.sores().find(|id| !ocupados.contains(id)))
        };
        let id = id.ok_or_else(|| argumento("no queda un codificador libre para esa pantalla"))?;
        let enlace = match salida.enlaces {
            2 => 2,
            _ => 1,
        };
        Ok(Sor { id, enlace: if analogica { 0 } else { enlace } })
    }

    /// Lo que la salida no puede con ese modo.
    fn limitar(
        &self,
        s: &Soporte<'_>,
        c: &Conector,
        salida: &Salida,
        modo: &Modo,
        senal: TipoSenal,
        monitor: Option<&Edid>,
    ) -> Result<(), Fallo> {
        let khz = modo.reloj_khz;
        let mal = |tope: u32| {
            argumento(format!("{}×{} a {khz} kHz: por el conector {} no pasan más de {tope} kHz", modo.ancho, modo.alto, c.id))
        };
        let tope = match salida.tipo {
            TipoSalida::Analogica => 400_000,
            TipoSalida::Lvds => 224_000,
            TipoSalida::Tmds if senal == TipoSenal::Hdmi => {
                let mut tope = if s.chip.familia >= Familia::Maxwell2 { 600_000 } else { 340_000 };
                if let Some(m) = monitor.map(Edid::reloj_tmds_maximo_khz)
                    && m != 0
                {
                    tope = tope.min(m);
                }
                tope
            }
            TipoSalida::Tmds if salida.enlaces == 3 => 330_000,
            TipoSalida::Tmds => 165_000,
            TipoSalida::Dp => {
                let mut aux = c.aux(s.regs, s.chip).ok_or_else(|| Fallo::no_soportado("el conector no tiene AUX"))?;
                let caps = Capacidades::leer(&mut aux, c.panel())?;
                let limites = Limites {
                    carriles: salida.dp_carriles.clamp(1, 4),
                    simbolo_khz: u32::from(salida.dp_velocidad.max(0x06)) * 27_000,
                    voltaje: 3,
                    preenfasis: 3,
                    patron3: true,
                    patron4: true,
                };
                if enlace::candidatos(&caps, &limites, khz, 6 * 3 * 16, false).is_empty() {
                    return Err(argumento(format!("{khz} kHz no caben en el enlace: {}", caps.describir())));
                }
                return Ok(());
            }
            _ => return Err(Fallo::no_soportado("ese tipo de salida")),
        };
        if khz > tope { Err(mal(tope)) } else { Ok(()) }
    }

    /// Bits por color que van por el cable.
    fn bits_para(&self, c: &Conector, salida: &Salida, pedidos: u8, monitor: Option<&Edid>, khz: u32) -> u8 {
        let del_monitor = monitor.map_or(8, |m| if m.digital && m.bits_por_color != 0 { m.bits_por_color } else { 8 });
        match salida.tipo {
            TipoSalida::Dp => {
                let quiere = if pedidos == 0 { del_monitor.min(8) } else { pedidos.min(del_monitor.max(8)) };
                let quiere = match quiere {
                    0..=6 => 6,
                    7..=9 => 8,
                    _ => 10,
                };
                // Un panel de 6 bits no gana nada con más.
                if c.panel() && del_monitor == 6 && khz != 0 { 6 } else { quiere }
            }
            // Los paneles LVDS van como los dejó la placa; por TMDS, 8.
            TipoSalida::Lvds => del_monitor.clamp(6, 8),
            _ => 8,
        }
    }

    /// Cómo van los píxeles por el cable, comprobado contra el monitor y el
    /// chip. `bits` es lo que la salida admite en RGB.
    fn color_para(&self, pedido: &Encender, senal: TipoSenal, monitor: Option<&Edid>, bits: u8) -> Result<Color, Fallo> {
        let nvdisplay = self.canales.generacion == Generacion::NvDisplay;
        let hdmi = senal == TipoSenal::Hdmi;
        let cta = monitor.map(|m| &m.cta);
        let dp = senal == TipoSenal::DisplayPort;
        if let Some(m) = &pedido.hdr {
            if !hdmi && !(dp && nvdisplay) {
                return Err(Fallo::no_soportado("HDR por esta salida en este chip: no hay cómo mandar el paquete"));
            }
            if dp && matches!(pedido.colorimetria, Colorimetria::Bt2020 | Colorimetria::DciP3) {
                return Err(Fallo::no_soportado("HDR por DisplayPort con BT.2020 o DCI-P3: el enlace no lo marca"));
            }
            let curva = match m.transferencia {
                Transferencia::Pq => 0x04,
                Transferencia::Hlg => 0x08,
            };
            if cta.and_then(|c| c.hdr).is_none_or(|h| h.curvas & curva == 0) {
                return Err(argumento("el monitor no declara esa curva de HDR"));
            }
            if hdmi && !nvdisplay && infoframe::vic_hdmi(&pedido.modo) != 0 {
                return Err(Fallo::no_soportado("HDR en un modo 4K de HDMI en este chip: los dos paquetes no caben"));
            }
        }
        let admite_422 = cta.is_some_and(|c| c.ycbcr_422);
        let codificacion = match pedido.codificacion {
            // 10 bits por HDMI van en 4:2:2; si no, RGB.
            Codificacion::Automatica if hdmi && pedido.hdr.is_some() && pedido.bits != 8 && admite_422 && nvdisplay => {
                Codificacion::Ycc422
            }
            Codificacion::Automatica => Codificacion::Rgb,
            c => c,
        };
        let (ycc, medio) = match codificacion {
            Codificacion::Automatica | Codificacion::Rgb => (false, false),
            Codificacion::Ycc420 => return Err(Fallo::no_soportado("mandar YCbCr 4:2:0: la pantalla de este chip no lo hace")),
            Codificacion::Ycc444 | Codificacion::Ycc422 => {
                let medio = codificacion == Codificacion::Ycc422;
                if !hdmi && !(dp && !medio) {
                    return Err(Fallo::no_soportado("esa codificación YCbCr por esta salida"));
                }
                if cta.is_none_or(|c| if medio { !c.ycbcr_422 } else { !c.ycbcr_444 }) {
                    return Err(argumento("el monitor no declara esa codificación YCbCr"));
                }
                (true, medio)
            }
        };
        let colores = cta.and_then(|c| c.colorimetria);
        match pedido.colorimetria {
            Colorimetria::Bt2020 => {
                let bit = if ycc { 0x40 } else { 0x80 };
                if colores.is_none_or(|c| c.0 & bit == 0) {
                    return Err(argumento("el monitor no declara BT.2020"));
                }
            }
            Colorimetria::DciP3 => {
                if ycc {
                    return Err(Fallo::no_soportado("DCI-P3 en YCbCr"));
                }
                if colores.is_none_or(|c| c.1 & 0x80 == 0) {
                    return Err(argumento("el monitor no declara DCI-P3"));
                }
            }
            _ => {}
        }
        let matriz = match pedido.colorimetria {
            _ if !ycc => 0,
            Colorimetria::Bt601 => 1,
            Colorimetria::Bt709 => 2,
            Colorimetria::Bt2020 if dp => {
                return Err(Fallo::no_soportado("YCbCr BT.2020 por DisplayPort: el enlace no lo marca"));
            }
            Colorimetria::Bt2020 if nvdisplay => 3,
            Colorimetria::Bt2020 => return Err(Fallo::no_soportado("YCbCr BT.2020 en este chip")),
            // La del modo: 601 para definición estándar.
            _ if pedido.modo.alto < 720 => 1,
            _ => 2,
        };
        let bits = match medio {
            false => bits,
            true if pedido.bits == 0 && pedido.hdr.is_some() => 10,
            true if pedido.bits >= 10 => 10,
            true => 8,
        };
        Ok(Color { bits, ycc: matriz, medio })
    }

    /// La imagen principal de un cambio, comprobada contra el modo, con su
    /// recorte y escalado si los tiene.
    fn imagen_de(
        &self,
        e: &EstadoPlano,
        modo: &Modo,
        bufers: Bufers<'_>,
    ) -> Result<(u32, Imagen, Option<Encaje>), Fallo> {
        if e.alfa != 255 || e.giro != Giro::Ninguno {
            return Err(Fallo::no_soportado("opacidad o giro del plano principal"));
        }
        let b = bufers(e.bufer)?;
        let f = b.formato.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", e.bufer)))?;
        let pantalla = EnPantalla { x: 0, y: 0, ancho: modo.ancho, alto: modo.alto };
        let d = e.destino.unwrap_or(pantalla);
        let llena = (d.x, d.y, d.ancho, d.alto) == (0, 0, modo.ancho, modo.alto);
        // Sin origen: la esquina del tamaño del modo si llena la pantalla, y
        // la superficie entera si va a otra zona.
        let o = e.origen.unwrap_or(if llena {
            Zona2d { x: 0, y: 0, ancho: modo.ancho, alto: modo.alto }
        } else {
            Zona2d { x: 0, y: 0, ancho: b.ancho, alto: b.alto }
        });
        let dentro = |desde: u32, largo: u32, tope: u32| largo > 0 && desde.checked_add(largo).is_some_and(|f| f <= tope);
        if !dentro(o.x, o.ancho, b.ancho) || !dentro(o.y, o.alto, b.alto) {
            return Err(argumento(format!(
                "una imagen de {}×{} no cubre lo que se pide mostrar en el modo {}×{}",
                b.ancho, b.alto, modo.ancho, modo.alto
            )));
        }
        let (Ok(x), Ok(y)) = (u32::try_from(d.x), u32::try_from(d.y)) else {
            return Err(Fallo::no_soportado("un plano principal que sale de la pantalla"));
        };
        if !dentro(x, d.ancho, modo.ancho) || !dentro(y, d.alto, modo.alto) {
            return Err(Fallo::no_soportado("un plano principal que sale de la pantalla"));
        }
        if b.paso % 256 != 0 || b.direccion % 256 != 0 {
            return Err(argumento("la imagen tiene que estar alineada a 256 bytes"));
        }
        let mut imagen =
            Imagen { direccion: b.direccion, ancho: modo.ancho, alto: modo.alto, paso: b.paso, formato: codigo(f)? };
        if llena && (o.x, o.y, o.ancho, o.alto) == (0, 0, modo.ancho, modo.alto) {
            return Ok((e.bufer, imagen, None));
        }
        let encaje = Encaje { origen: (o.x, o.y), fuente: (o.ancho, o.alto), posicion: (x, y), tamano: (d.ancho, d.alto) };
        if [o.ancho, o.alto, d.ancho, d.alto, b.ancho, b.alto].iter().any(|&v| v > 8192) || o.x > 0x7fff || o.y > 0x7fff {
            return Err(Fallo::no_soportado("recortar o escalar imágenes de más de 8192 puntos de lado"));
        }
        // Sin el cálculo de ancho de banda no se achica más que a la mitad.
        if o.ancho > d.ancho.saturating_mul(2) || o.alto > d.alto.saturating_mul(2) {
            return Err(Fallo::no_soportado("achicar el plano principal a menos de la mitad"));
        }
        let t = Tiempos::de(modo)?;
        if t.entrelazado && encaje.usa_escalador(&t) {
            return Err(Fallo::no_soportado("escalar en un modo entrelazado"));
        }
        imagen.ancho = b.ancho;
        imagen.alto = b.alto;
        Ok((e.bufer, imagen, Some(encaje)))
    }

    /// El plano superpuesto de un cambio, comprobado y recortado a la
    /// pantalla; `None` si queda entero fuera.
    fn capa_de(&self, e: &EstadoPlano, modo: &Modo, bufers: Bufers<'_>) -> Result<Option<(u32, Capa)>, Fallo> {
        let nvdisplay = self.canales.generacion == Generacion::NvDisplay;
        if e.giro != Giro::Ninguno {
            return Err(Fallo::no_soportado("girar un plano superpuesto"));
        }
        let b = bufers(e.bufer)?;
        let f = b.formato.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", e.bufer)))?;
        let yuv = matches!(f, Formato::Yuyv | Formato::Uyvy);
        let codigo = match f {
            Formato::Yuyv => 0x28,
            Formato::Uyvy => 0x29,
            // El canal de superpuesto de EVO no tiene estos órdenes.
            Formato::Xbgr8888 | Formato::Abgr8888 | Formato::Rgb565 if !nvdisplay => {
                return Err(Fallo::no_soportado(&format!("un plano superpuesto {f:?} en este chip")));
            }
            f => codigo(f)?,
        };
        let con_alfa =
            matches!(f, Formato::Argb8888 | Formato::Abgr8888 | Formato::Argb2101010 | Formato::Abgr2101010);
        let mezcla = match e.mezcla {
            MezclaPlano::Premultiplicada if con_alfa => 1,
            MezclaPlano::Recta if con_alfa => 2,
            _ => 0,
        };
        if !nvdisplay && (e.alfa != 255 || mezcla != 0) {
            return Err(Fallo::no_soportado("mezclar el plano superpuesto en este chip: va opaco"));
        }
        let o = e.origen.unwrap_or(Zona2d { x: 0, y: 0, ancho: b.ancho, alto: b.alto });
        let dentro = |desde: u32, largo: u32, tope: u32| largo > 0 && desde.checked_add(largo).is_some_and(|f| f <= tope);
        if !dentro(o.x, o.ancho, b.ancho) || !dentro(o.y, o.alto, b.alto) {
            return Err(argumento("la zona del plano no está dentro de su superficie"));
        }
        let d = e.destino.unwrap_or(EnPantalla { x: 0, y: 0, ancho: modo.ancho, alto: modo.alto });
        if (d.ancho, d.alto) != (o.ancho, o.alto) {
            return Err(Fallo::no_soportado("escalar un plano superpuesto"));
        }
        if b.paso % 256 != 0 || b.direccion % 256 != 0 {
            return Err(argumento("la imagen tiene que estar alineada a 256 bytes"));
        }
        let ycc = match e.colorimetria {
            _ if !yuv => 0,
            Colorimetria::Bt601 => 1,
            Colorimetria::Bt709 => 2,
            Colorimetria::Bt2020 if nvdisplay => 3,
            Colorimetria::Bt2020 | Colorimetria::DciP3 => {
                return Err(Fallo::no_soportado("esa colorimetría en un plano YCbCr"));
            }
            Colorimetria::Normal if b.alto < 720 => 1,
            Colorimetria::Normal => 2,
        };
        let completo = yuv && e.rango_completo;
        if completo && !nvdisplay {
            return Err(Fallo::no_soportado("YCbCr de rango completo en un plano en este chip"));
        }
        // Lo que se ve: la parte del destino que cae en la pantalla.
        let recorte = |desde: i32, largo: u32, tope: u32| {
            let inicio = i64::from(desde).max(0);
            let fin = (i64::from(desde) + i64::from(largo)).min(i64::from(tope));
            (fin > inicio).then(|| (inicio as u32, (inicio - i64::from(desde)) as u32, (fin - inicio) as u32))
        };
        let (Some((x, saltado_x, mut ancho)), Some((y, saltado_y, alto))) =
            (recorte(d.x, d.ancho, modo.ancho), recorte(d.y, d.alto, modo.alto))
        else {
            return Ok(None);
        };
        let mut origen_x = o.x + saltado_x;
        if yuv {
            // Los pares de puntos comparten color.
            origen_x &= !1;
            ancho &= !1;
            if ancho == 0 {
                return Ok(None);
            }
        }
        let imagen = Imagen { direccion: b.direccion, ancho: b.ancho, alto: b.alto, paso: b.paso, formato: codigo };
        let capa = Capa {
            imagen,
            origen: (origen_x, o.y + saltado_y),
            posicion: (x, y),
            tamano: (ancho, alto),
            alfa: e.alfa,
            mezcla,
            ycc,
            completo,
        };
        Ok(Some((e.bufer, capa)))
    }

    /// Enciende (en `nuevas`) el conector `id` con `modo`.
    #[allow(clippy::too_many_arguments)]
    fn planear(&mut self, s: &mut Soporte<'_>, obra: &mut Obra, id: u32, pedido: &Encender) -> Result<u8, Fallo> {
        let (modo, monitor) = (pedido.modo, pedido.monitor.clone());
        let padre = self.ramas.rama(id).map(|r| r.padre);
        if padre.is_none() && self.ramas.hay_red(id) {
            return Err(argumento(format!(
                "el conector {id} tiene un concentrador MST: sus monitores son conectores aparte"
            )));
        }
        let c = self.conector(padre.unwrap_or(id))?.clone();
        if !c.conectado(s.regs, s.chip) {
            return Err(argumento(format!("el conector {id} no tiene nada enchufado")));
        }
        let monitor = match (monitor, padre) {
            (Some(m), _) => Some(m),
            (None, Some(_)) => self.ramas.edid(s, &c, id).ok(),
            (None, None) => c.edid(s.regs, s.chip).ok(),
        };
        let leido = monitor.as_deref().and_then(|b| Edid::leer(b).ok());
        let salida = match padre {
            Some(_) => c.salida(TipoSalida::Dp).copied().ok_or_else(|| Fallo::protocolo("MST sin salida DisplayPort"))?,
            None => self.elegir_salida(s, &c, leido.as_ref())?,
        };
        let h = match self.cabeza_de(id) {
            Some(h) => h,
            None => {
                self.canales
                    .recursos
                    .cabezas()
                    .find(|&h| {
                        h < 4
                            && salida.cabezas & (1 << h) != 0
                            && obra.nuevas[usize::from(h)].is_none()
                            && (self.tocadas & (1 << h) != 0 || self.heredadas[usize::from(h)].is_none())
                    })
                    .ok_or_else(|| argumento("no queda una cabeza libre para otra pantalla"))?
            }
        };
        if modo.entrelazado && matches!(salida.tipo, TipoSalida::Dp | TipoSalida::Lvds) {
            return Err(Fallo::no_soportado("los modos entrelazados por DisplayPort o por el panel"));
        }
        if salida.cabezas & (1 << h) == 0 {
            return Err(argumento(format!("la cabeza {h} no sirve para el conector {id}")));
        }
        let i = usize::from(h);
        let tiempos = Tiempos::de(&modo)?;
        let senal = self.senal_de(&salida, leido.as_ref());
        // Solo lo que el monitor declara, o lo que ya está mostrando.
        let puesto = obra.nuevas[i].as_ref().map(|a| a.modo).or_else(|| self.heredadas[i].map(|x| x.modo));
        if let Some(e) = &leido
            && !e.modos().iter().any(|m| mismo_modo(m, &modo))
            && !puesto.is_some_and(|m| mismo_modo(&m, &modo))
        {
            if e.modos_420().iter().any(|m| mismo_modo(m, &modo)) {
                return Err(Fallo::no_soportado(
                    "ese modo: el monitor solo lo admite en YCbCr 4:2:0 y la pantalla de este chip no lo manda",
                ));
            }
            return Err(argumento(format!(
                "el monitor del conector {id} no declara {}×{} a {} kHz",
                modo.ancho, modo.alto, modo.reloj_khz
            )));
        }
        self.limitar(s, &c, &salida, &modo, senal, leido.as_ref())?;
        // Con HDR y sin pedir bits, 10 donde el monitor llegue. En MST, 10 solo
        // si se piden (o por HDR); si no, 8.
        let pedidos_bits = if pedido.bits == 0 && pedido.hdr.is_some() { 10 } else { pedido.bits };
        let bits = match padre {
            Some(_) if pedidos_bits >= 10 && leido.as_ref().is_some_and(|m| m.bits_por_color >= 10) => 10,
            Some(_) => 8,
            None => self.bits_para(&c, &salida, pedidos_bits, leido.as_ref(), modo.reloj_khz),
        };
        let color = self.color_para(pedido, senal, leido.as_ref(), bits)?;
        // Los monitores de una red comparten el SOR y el enlace.
        let mut compartido = None;
        if let Some(padre) = padre {
            let mut pedidos = Vec::from([(id, modo.reloj_khz, color.bits)]);
            compartido = self.ramas.tronco(padre).map(|t| t.sor);
            for (j, a) in obra.nuevas.iter().enumerate() {
                if let Some(a) = a
                    && j != i
                    && a.conector != id
                    && self.ramas.rama(a.conector).is_some_and(|r| r.padre == padre)
                {
                    pedidos.push((a.conector, a.modo.reloj_khz, a.bits));
                    compartido = compartido.or(Some(a.conexion.codificador));
                }
            }
            self.ramas.comprobar(s.chip, &c, &pedidos)?;
        }
        let mut codificador = match compartido {
            Some(sor) => sor,
            None => self.elegir_sor(s, &salida, h, &obra.nuevas)?,
        };
        let protocolo = match salida.tipo {
            TipoSalida::Tmds if salida.enlaces == 3 && senal != TipoSenal::Hdmi && modo.reloj_khz > 165_000 => {
                codificador.enlace = 3;
                5
            }
            TipoSalida::Tmds => {
                if codificador.enlace == 2 { 2 } else { 1 }
            }
            TipoSalida::Dp => {
                if codificador.enlace == 2 { 9 } else { 8 }
            }
            _ => 0,
        };
        for (j, otra) in obra.nuevas.iter().enumerate() {
            if let Some(o) = otra
                && j != i
                && o.conexion.salida.bus == salida.bus
                && o.conexion.salida.indice != salida.indice
            {
                return Err(argumento("esas dos salidas comparten cables: no pueden ir a la vez"));
            }
        }
        let previa = obra.nuevas[i].take().filter(|a| a.conector == id);
        // Los planos se miden en la pantalla: con otro tamaño no valen.
        let igual = previa.as_ref().is_some_and(|a| (a.modo.ancho, a.modo.alto) == (modo.ancho, modo.alto));
        obra.nuevas[i] = Some(Activa {
            conector: id,
            conexion: Conexion { salida, codificador, protocolo },
            modo,
            tiempos,
            senal,
            bits: color.bits,
            color,
            colorimetria: pedido.colorimetria,
            hdr: pedido.hdr,
            dp: None,
            imagen: previa.as_ref().filter(|a| igual || a.encaje.is_none()).and_then(|a| a.imagen),
            encaje: previa.as_ref().filter(|_| igual).and_then(|a| a.encaje),
            matriz: previa.as_ref().and_then(|a| a.matriz),
            superpuesto: previa.as_ref().filter(|_| igual).and_then(|a| a.superpuesto),
            cursor: previa.as_ref().and_then(|a| a.cursor),
            posicion: previa.as_ref().map_or((0, 0), |a| a.posicion),
            gama: previa.and_then(|a| a.gama),
            monitor,
            sonido: false,
        });
        obra.encender |= 1 << h;
        if self.activas[i].is_some() || (self.tocadas & (1 << h) == 0 && self.heredadas[i].is_some()) {
            obra.soltar |= 1 << h;
        }
        Ok(h)
    }

    /// Lo que habría que hacer, comprobado, sin tocar la pantalla.
    fn armar(&mut self, s: &mut Soporte<'_>, cambios: &[CambioPantalla], bufers: Bufers<'_>) -> Result<Obra, Fallo> {
        let mut obra = Obra {
            nuevas: self.activas.clone(),
            soltar: 0,
            encender: 0,
            imagen: 0,
            superpuesto: 0,
            cursor: 0,
            color: 0,
        };
        for cambio in cambios {
            let id = cambio.conector;
            self.fisico(id)?;
            if cambio.variable == Some(true) {
                return Err(Fallo::no_soportado("la frecuencia variable"));
            }
            let h = match &cambio.senal {
                Some(Senal::Apagar) => {
                    if let Some(h) = self.cabeza_de(id) {
                        obra.nuevas[usize::from(h)] = None;
                        obra.soltar |= 1 << h;
                    }
                    continue;
                }
                Some(Senal::Encender(e)) => {
                    self.planear(s, &mut obra, id, e)?
                }
                None => {
                    let h = self
                        .cabeza_de(id)
                        .ok_or_else(|| argumento(format!("el conector {id} no está encendido")))?;
                    // Lo del firmware se toma con su mismo modo.
                    if self.activas[usize::from(h)].is_none() {
                        let modo = self.heredadas[usize::from(h)].map(|x| x.modo);
                        let modo = modo.ok_or_else(|| argumento("la cabeza no tiene modo"))?;
                        self.planear(s, &mut obra, id, &Encender { modo, ..Encender::default() })?
                    } else {
                        h
                    }
                }
            };
            let i = usize::from(h);
            let Some(activa) = obra.nuevas[i].as_mut() else { continue };
            for plano in &cambio.planos {
                match (plano.plano, &plano.estado) {
                    (ClasePlano::Primario, Some(e)) => {
                        let (bufer, imagen, encaje) = self.imagen_de(e, &activa.modo, bufers)?;
                        activa.imagen = Some((bufer, imagen));
                        activa.encaje = encaje;
                        obra.imagen |= 1 << h;
                    }
                    (ClasePlano::Primario, None) => {
                        activa.imagen = None;
                        activa.encaje = None;
                        obra.imagen |= 1 << h;
                    }
                    (ClasePlano::Superpuesto(0), estado) => {
                        if estado.is_some() && !self.canales.admite_superpuesto(h) {
                            return Err(Fallo::no_soportado("un plano superpuesto en esta cabeza"));
                        }
                        activa.superpuesto = match estado {
                            Some(e) => self.capa_de(e, &activa.modo, bufers)?,
                            None => None,
                        };
                        obra.superpuesto |= 1 << h;
                    }
                    (ClasePlano::Superpuesto(_), Some(_)) => {
                        return Err(Fallo::no_soportado("más de un plano superpuesto por pantalla"));
                    }
                    (ClasePlano::Superpuesto(_), None) => {}
                }
            }
            if let Some(cursor) = &cambio.cursor {
                if let Some(f) = cursor {
                    let b = bufers(f.bufer)?;
                    if b.ancho > PUNTERO_MAXIMO || b.alto > PUNTERO_MAXIMO || b.formato.is_none() {
                        return Err(argumento(format!("el puntero va de 1 a {PUNTERO_MAXIMO} de lado")));
                    }
                }
                activa.cursor = *cursor;
                obra.cursor |= 1 << h;
            }
            if let Some(gama) = &cambio.gama {
                activa.gama = gama.clone();
                obra.color |= 1 << h;
            }
            if let Some(matriz) = &cambio.matriz {
                activa.matriz = matriz.as_ref().map(matriz_de).transpose()?;
                obra.color |= 1 << h;
                // En NVDisplay la lleva cada ventana: se vuelven a poner.
                if self.canales.generacion == Generacion::NvDisplay {
                    obra.imagen |= 1 << h;
                }
                if activa.superpuesto.is_some() {
                    obra.superpuesto |= 1 << h;
                }
            }
            if activa.superpuesto.is_some_and(|(_, capa)| capa.ycc != 0) && activa.matriz.is_some() {
                return Err(Fallo::no_soportado("una matriz de color con un plano YCbCr"));
            }
            if activa.superpuesto.is_some() && escalado(activa).is_some() {
                return Err(Fallo::no_soportado(
                    "un plano superpuesto con el principal escalado: el escalador es de toda la pantalla",
                ));
            }
            // Cambiar lo que pasa por el escalador es como cambiar de modo.
            if let Some(antes) = &self.activas[i]
                && obra.encender & (1 << h) == 0
                && escalado(antes) != escalado(activa)
            {
                activa.sonido = false;
                obra.encender |= 1 << h;
                obra.soltar |= 1 << h;
            }
            if obra.encender & (1 << h) != 0 && activa.imagen.is_none() {
                return Err(argumento("para encender una pantalla hace falta su imagen"));
            }
        }
        Ok(obra)
    }

    /// Si el escalador de cada cabeza que se enciende filtra líneas de ese
    /// ancho. En EVO solo se puede preguntar con los canales abiertos.
    fn validar_escala(&mut self, s: &mut Soporte<'_>, obra: &Obra) -> Result<(), Fallo> {
        if self.canales.generacion != Generacion::NvDisplay && !self.canales.abiertos() {
            return Ok(());
        }
        for h in (0..4u8).filter(|h| obra.encender & (1 << h) != 0) {
            let Some(e) = obra.nuevas[usize::from(h)].as_ref().and_then(|a| a.encaje) else { continue };
            if e.fuente == e.tamano {
                continue;
            }
            let lineas = self.canales.lineas_escalador(s.regs, h)?;
            if e.fuente.0.min(e.tamano.0) > lineas {
                return Err(Fallo::no_soportado(&format!(
                    "escalar líneas de {} puntos: el escalador de la cabeza {h} filtra hasta {lineas}",
                    e.fuente.0.min(e.tamano.0)
                )));
            }
        }
        Ok(())
    }

    pub fn comprobar(&mut self, s: &mut Soporte<'_>, cambios: &[CambioPantalla], bufers: Bufers<'_>) -> Result<(), Fallo> {
        let obra = self.armar(s, cambios, bufers)?;
        self.validar_escala(s, &obra)
    }

    // --- Hacerlo --------------------------------------------------------------------------

    /// Abre los canales la primera vez.
    fn abrir(&mut self, s: &mut Soporte<'_>) -> Result<(), Fallo> {
        self.canales.abrir(s.regs, self.vram_total)
    }

    /// El panel con energía antes de hablarle.
    fn encender_panel(&mut self, s: &mut Soporte<'_>, id: u32) -> Result<(), Fallo> {
        if !self.conector(id)?.panel() {
            return Ok(());
        }
        if let Some(g) = s.dcb.gpio(funcion::ENCENDIDO_PANEL)
            && !bus::gpio_activo(s.regs, g)
        {
            bus::gpio_poner(s.regs, g, true);
            espera::pausa_ms(300);
        }
        Ok(())
    }

    fn luz(&self, s: &Soporte<'_>, si: bool) {
        if let Some(g) = s.dcb.gpio(funcion::LUZ) {
            bus::gpio_poner(s.regs, g, si);
        }
    }

    /// Suelta las cabezas `soltar`: la primera tanda de un cambio.
    fn soltar(&mut self, s: &mut Soporte<'_>, soltar: u8) -> Result<(), Fallo> {
        let generacion = self.canales.generacion;
        let mut cambio = Cambio::default();
        for h in 0..4u8 {
            let i = usize::from(h);
            if soltar & (1 << h) == 0 {
                continue;
            }
            let conexion = self.activas[i]
                .as_ref()
                .map(|a| a.conexion)
                .or_else(|| self.heredadas[i].map(|x| x.conexion));
            cambio.antes[i] = conexion;
            let Some(c) = conexion else { continue };
            if let Some((rama, x)) = self.rama_de(h) {
                self.ramas.soltar_antes(s, &x, rama);
            }
            if self.activas[i].as_ref().is_some_and(|a| a.sonido) {
                sor::hda_pantalla(s.regs, generacion == Generacion::NvDisplay, c.codificador.id, h, None);
            }
            if self.conectores.iter().any(|x| x.panel() && x.salidas.iter().any(|o| o.indice == c.salida.indice)) {
                self.luz(s, false);
            }
            if c.salida.tipo == TipoSalida::Dp && self.activas[i].as_ref().is_some_and(|a| a.hdr.is_some()) {
                sor::dp_paquete_hdr(s.regs, h, None);
            }
            self.canales.imagen(s.regs, h, None, None)?;
            self.canales.puntero(s.regs, h, None)?;
            if self.activas[i].as_ref().is_some_and(|a| a.superpuesto.is_some()) {
                self.canales.superpuesto(s.regs, h, None)?;
                self.canales.reservar_superpuesto(s.regs, h, false)?;
            }
            if c.salida.tipo == TipoSalida::Analogica {
                self.canales.salida_analogica(s.regs, c.codificador.id, 0)?;
            } else {
                // Las cabezas que siguen en ese SOR (MST) se quedan.
                let quedan = self.duenos(c.codificador.id, soltar);
                let protocolo = if quedan == 0 { 0 } else { u32::from(c.protocolo) };
                self.canales.salida(s.regs, c.codificador.id, quedan, protocolo)?;
            }
        }
        let recursos = self.canales.recursos;
        self.canales.aplicar(s.regs, soltar, &mut |p| supervisor::paso(s, generacion, &recursos, &cambio, p))?;
        // Ya sin cabeza, se apaga lo del lado del cable.
        for h in 0..4u8 {
            let i = usize::from(h);
            if soltar & (1 << h) == 0 {
                continue;
            }
            let Some(c) = cambio.antes[i] else { continue };
            let rama = self.rama_de(h);
            let volta = generacion == Generacion::NvDisplay;
            match c.salida.tipo {
                TipoSalida::Dp if rama.is_some() => {
                    if let Some((rama, x)) = &rama {
                        self.ramas.soltar_despues(s, volta, x, *rama);
                    }
                }
                TipoSalida::Dp => {
                    let conector = self.conectores.iter().find(|x| x.salidas.iter().any(|o| o.indice == c.salida.indice));
                    if let Some(x) = conector {
                        let avisos = dp::apagar(s, x, &c.salida, c.codificador, h);
                        s.avisos.extend(avisos);
                    }
                }
                TipoSalida::Tmds => {
                    sor::hdmi(s.regs, generacion == Generacion::NvDisplay, h, None);
                    c.codificador.scdc(s.regs, s.chip, false, false, false);
                }
                _ => {}
            }
            if c.salida.tipo == TipoSalida::Analogica {
                sor::dac_energia(s.regs, c.codificador.id, false)?;
            } else if self.duenos(c.codificador.id, soltar) == 0 {
                sor::rutear(s.regs, s.chip, c.salida.salidas_or, c.salida.enlaces, None);
            }
            self.activas[i] = None;
            self.tocadas |= 1 << h;
        }
        Ok(())
    }

    /// Si la cabeza `h` muestra un monitor MST: su conector y el de la placa.
    fn rama_de(&self, h: u8) -> Option<(u32, Conector)> {
        let id = self.activas[usize::from(h)].as_ref()?.conector;
        let padre = self.ramas.rama(id)?.padre;
        Some((id, self.conector(padre).ok()?.clone()))
    }

    /// Las cabezas, fuera de `menos`, que alimenta el SOR `sor`.
    fn duenos(&self, sor: u8, menos: u8) -> u8 {
        (0..4u8)
            .filter(|&h| menos & (1 << h) == 0)
            .filter(|&h| {
                let i = usize::from(h);
                let conexion = match &self.activas[i] {
                    Some(a) => Some(a.conexion),
                    None => self.heredadas[i].filter(|_| self.tocadas & (1 << h) == 0).map(|x| x.conexion),
                };
                conexion.is_some_and(|c| c.salida.tipo != TipoSalida::Analogica && c.codificador.id == sor)
            })
            .fold(0, |m, h| m | 1 << h)
    }

    /// Deja la salida lista: cruce, energía y, en DisplayPort, el enlace entrenado.
    fn preparar_salida(&mut self, s: &mut Soporte<'_>, h: u8, a: &mut Activa) -> Result<(), Fallo> {
        let c = a.conexion;
        if c.salida.tipo == TipoSalida::Analogica {
            return sor::dac_energia(s.regs, c.codificador.id, true);
        }
        sor::rutear(s.regs, s.chip, c.salida.salidas_or, c.salida.enlaces, Some(c.codificador));
        c.codificador.encender(s.regs)?;
        if c.salida.tipo != TipoSalida::Dp {
            return Ok(());
        }
        if let Some(padre) = self.ramas.rama(a.conector).map(|r| r.padre) {
            let x = self.conector(padre)?.clone();
            let volta = self.canales.generacion == Generacion::NvDisplay;
            return self.ramas.encender(s, volta, &x, a.conector, c.codificador, h, a.modo.reloj_khz, a.bits);
        }
        self.encender_panel(s, a.conector)?;
        let conector = self
            .conectores
            .iter()
            .find(|x| x.id == a.conector)
            .ok_or_else(|| argumento("el conector se fue"))?;
        // Con menos bits por color si el enlace no alcanza.
        let mut ultimo = None;
        for bits in [a.bits, 8, 6] {
            if bits > a.bits {
                continue;
            }
            match dp::encender(s, conector, &c.salida, c.codificador, h, a.modo.reloj_khz, bits, false) {
                Ok(e) => {
                    a.bits = bits;
                    a.dp = Some(e);
                    return Ok(());
                }
                Err(f) => ultimo = Some(f),
            }
        }
        Err(ultimo.unwrap_or_else(|| Fallo::protocolo("el enlace DisplayPort no entrenó")))
    }

    /// Lo que va por el cable después de que la cabeza ya barre.
    fn completar(&mut self, s: &mut Soporte<'_>, h: u8, a: &Activa) -> Result<(), Fallo> {
        let volta = self.canales.generacion == Generacion::NvDisplay;
        let c = a.conexion;
        if c.salida.tipo == TipoSalida::Tmds {
            let khz = a.modo.reloj_khz;
            let hdmi = a.senal == TipoSenal::Hdmi;
            let rapido = khz > 340_000;
            c.codificador.scdc(s.regs, s.chip, rapido, hdmi && rapido, false);
            if hdmi {
                let hueco = a.modo.h_total.saturating_sub(a.modo.ancho + 56 + 18) / 32;
                sor::hdmi(s.regs, volta, h, Some((hueco.min(0x1f) as u8, 56)));
                let leido = a.monitor.as_deref().and_then(|b| Edid::leer(b).ok());
                let codificacion = match (a.color.ycc, a.color.medio) {
                    (0, _) => Codificacion::Rgb,
                    (_, true) => Codificacion::Ycc422,
                    _ => Codificacion::Ycc444,
                };
                let avi = infoframe::avi_con(&a.modo, leido.as_ref(), codificacion, a.colorimetria);
                sor::infoframe_avi(s.regs, volta, h, Some(&avi[..4 + usize::from(avi[2]).min(13)]));
                let fabricante = (infoframe::vic_hdmi(&a.modo) != 0).then(|| infoframe::vendor_hdmi(&a.modo));
                let fabricante = fabricante.as_ref().map(|v| &v[..4 + usize::from(v[2]).min(13)]);
                let hdr = a.hdr.as_ref().map(|m| infoframe::hdr(Some(m)));
                let hdr = hdr.as_ref().map(|p| &p[..4 + usize::from(p[2]).min(26)]);
                // En EVO los dos paquetes comparten sitio; `color_para` no
                // deja pedir HDR con un modo que necesite el de fabricante.
                if volta {
                    sor::infoframe_fabricante(s.regs, volta, h, fabricante);
                    sor::infoframe_generico(s.regs, volta, h, hdr);
                } else if hdr.is_some() {
                    sor::infoframe_generico(s.regs, volta, h, hdr);
                } else {
                    sor::infoframe_fabricante(s.regs, volta, h, fabricante);
                }
            } else {
                sor::hdmi(s.regs, volta, h, None);
            }
            if hdmi && rapido {
                let conector = self.conector(a.conector)?;
                if let Some(mut i2c) = conector.i2c(s.regs, s.chip) {
                    ddc::aleatorizar(&mut i2c, true, true)?;
                    ddc::esperar_aleatorio(&mut i2c)?;
                }
            }
        }
        // HDR por DisplayPort: `color_para` solo lo deja en NVDisplay.
        if c.salida.tipo == TipoSalida::Dp
            && volta
            && let Some(m) = &a.hdr
        {
            sor::dp_paquete_hdr(s.regs, h, Some(infoframe::hdr_dp(Some(m))));
        }
        if let Some(padre) = self.ramas.rama(a.conector).map(|r| r.padre) {
            let x = self.conector(padre)?.clone();
            return self.ramas.confirmar(s, &x, a.conector);
        }
        if self.conector(a.conector)?.panel() {
            self.luz(s, true);
        }
        Ok(())
    }

    /// Enciende las cabezas de `obra.encender`: la segunda tanda.
    fn encender(&mut self, s: &mut Soporte<'_>, obra: &mut Obra) -> Result<(), Fallo> {
        let generacion = self.canales.generacion;
        let mut cambio = Cambio::default();
        for h in 0..4u8 {
            let i = usize::from(h);
            if obra.encender & (1 << h) == 0 {
                continue;
            }
            let Some(mut a) = obra.nuevas[i].clone() else { continue };
            self.preparar_salida(s, h, &mut a)?;
            self.canales.tabla(s.regs, h, &|n| curva(a.gama.as_ref(), n))?;
            self.canales.modo(s.regs, h, &a.tiempos, Color { bits: a.bits, ..a.color })?;
            self.canales.encaje(s.regs, h, &a.tiempos, a.encaje.as_ref())?;
            self.canales.matriz(s.regs, h, a.matriz)?;
            if a.superpuesto.is_some() {
                self.canales.reservar_superpuesto(s.regs, h, true)?;
            }
            self.canales.imagen(s.regs, h, a.imagen.as_ref().map(|x| &x.1), a.encaje.as_ref())?;
            let c = a.conexion;
            if c.salida.tipo == TipoSalida::Analogica {
                self.canales.salida_analogica(s.regs, c.codificador.id, 1 << h)?;
            } else {
                // Con MST, varias cabezas van al mismo SOR.
                let duenos = (0..4u8)
                    .filter(|&o| obra.encender & (1 << o) != 0)
                    .filter(|&o| {
                        obra.nuevas[usize::from(o)].as_ref().is_some_and(|x| {
                            x.conexion.salida.tipo != TipoSalida::Analogica && x.conexion.codificador.id == c.codificador.id
                        })
                    })
                    .fold(self.duenos(c.codificador.id, obra.encender), |m, o| m | 1 << o);
                self.canales.salida(s.regs, c.codificador.id, duenos, u32::from(c.protocolo))?;
            }
            cambio.despues[i] = Some(Plan { conexion: c, tiempos: a.tiempos, bits: a.bits, dp: a.dp });
            obra.nuevas[i] = Some(a);
        }
        let recursos = self.canales.recursos;
        self.canales.aplicar(s.regs, obra.encender, &mut |p| supervisor::paso(s, generacion, &recursos, &cambio, p))?;
        for h in 0..4u8 {
            let i = usize::from(h);
            if obra.encender & (1 << h) == 0 {
                continue;
            }
            let Some(a) = obra.nuevas[i].clone() else { continue };
            self.activas[i] = Some(a.clone());
            self.tocadas |= 1 << h;
            if let Some((_, capa)) = &a.superpuesto {
                self.canales.superpuesto(s.regs, h, Some(capa))?;
            }
            self.completar(s, h, &a)?;
        }
        Ok(())
    }

    /// Carga la imagen del puntero de la cabeza `h` desde su búfer.
    fn cargar_puntero(&mut self, s: &mut Soporte<'_>, h: u8, forma: Option<FormaCursor>, bufers: Bufers<'_>) -> Result<(), Fallo> {
        let Some(f) = forma else { return self.canales.puntero(s.regs, h, None) };
        let b = bufers(f.bufer)?;
        let lado = [32, 64, 128, 256]
            .into_iter()
            .find(|&l| l >= b.ancho.max(b.alto))
            .ok_or_else(|| argumento("el puntero es demasiado grande"))?;
        let regs = s.regs;
        let pixel = |x: u32, y: u32| {
            if x >= b.ancho || y >= b.alto {
                return 0;
            }
            mem::leer32(regs, b.direccion + u64::from(y) * u64::from(b.paso) + u64::from(x) * 4)
        };
        // El color 0 es transparente.
        self.canales.puntero(regs, h, Some((lado, &pixel)))
    }

    fn colocar_puntero(&self, s: &Soporte<'_>, h: u8) {
        let Some(a) = &self.activas[usize::from(h)] else { return };
        let Some(f) = a.cursor else { return };
        if let Some(c) = self.canales.cursores.get(usize::from(h)) {
            let (mut x, mut y) = a.posicion;
            // Con el escalador, el puntero va en la zona que se escala.
            if let Some(e) = a.encaje.filter(|e| e.usa_escalador(&a.tiempos)) {
                let llevar = |p: i32, desde: u32, mide: u32, fuente: u32| {
                    let v = (i64::from(p) - i64::from(desde)) * i64::from(fuente) / i64::from(mide.max(1));
                    v.clamp(-32_768, 32_767) as i32
                };
                x = llevar(x, e.posicion.0, e.tamano.0, e.fuente.0);
                y = llevar(y, e.posicion.1, e.tamano.1, e.fuente.1);
            }
            let x = x.saturating_sub(f.punta.0 as i32);
            let y = y.saturating_sub(f.punta.1 as i32);
            c.mover(s.regs, x, y);
        }
    }

    fn hacer(&mut self, s: &mut Soporte<'_>, mut obra: Obra, bufers: Bufers<'_>, en_vsync: bool) -> Result<(), Fallo> {
        self.abrir(s)?;
        if obra.soltar != 0 {
            self.soltar(s, obra.soltar)?;
        }
        if obra.encender != 0 {
            self.encender(s, &mut obra)?;
        }
        // Lo que cambia sin cambiar de modo.
        let mut tocadas = 0u8;
        for h in 0..4u8 {
            let i = usize::from(h);
            let bit = 1 << h;
            let Some(a) = obra.nuevas[i].clone() else { continue };
            let encendida = obra.encender & bit != 0;
            if obra.color & bit != 0 && !encendida {
                self.canales.tabla(s.regs, h, &|n| curva(a.gama.as_ref(), n))?;
                self.canales.matriz(s.regs, h, a.matriz)?;
                tocadas |= bit;
            }
            if obra.imagen & bit != 0 && !encendida {
                self.canales.imagen(s.regs, h, a.imagen.as_ref().map(|x| &x.1), a.encaje.as_ref())?;
                tocadas |= bit;
            }
            if obra.superpuesto & bit != 0 && !encendida {
                self.cambiar_superpuesto(s, h, a.superpuesto.map(|x| x.1))?;
                tocadas |= bit;
            }
            if obra.cursor & bit != 0 || (encendida && a.cursor.is_some()) {
                self.cargar_puntero(s, h, a.cursor, bufers)?;
                tocadas |= bit;
            }
            if let Some(vieja) = self.activas[i].as_mut() {
                vieja.imagen = a.imagen;
                vieja.encaje = a.encaje;
                vieja.matriz = a.matriz;
                vieja.superpuesto = a.superpuesto;
                vieja.gama = a.gama;
                vieja.cursor = a.cursor;
            }
            self.colocar_puntero(s, h);
        }
        if tocadas != 0 {
            if en_vsync {
                self.aplicar_nucleo(s, tocadas)?;
                for h in (0..4u8).filter(|h| tocadas & (1 << h) != 0) {
                    self.esperar_vsync(s, h)?;
                }
            } else {
                self.canales.lanzar(s.regs, tocadas)?;
            }
        }
        Ok(())
    }

    /// Aplica lo que haya en el canal del núcleo, fuera de un cambio de modo.
    fn aplicar_nucleo(&mut self, s: &mut Soporte<'_>, cabezas: u8) -> Result<(), Fallo> {
        let generacion = self.canales.generacion;
        let recursos = self.canales.recursos;
        let cambio = Cambio::default();
        self.canales.aplicar(s.regs, cabezas, &mut |p| supervisor::paso(s, generacion, &recursos, &cambio, p))
    }

    /// Pone, mueve o quita el plano superpuesto de una cabeza encendida. En EVO
    /// el núcleo lo reserva antes de usarlo y lo suelta después.
    fn cambiar_superpuesto(&mut self, s: &mut Soporte<'_>, h: u8, capa: Option<Capa>) -> Result<(), Fallo> {
        let antes = self.activas[usize::from(h)].as_ref().is_some_and(|a| a.superpuesto.is_some());
        let evo = self.canales.generacion != Generacion::NvDisplay;
        if evo && !antes && capa.is_some() {
            self.canales.reservar_superpuesto(s.regs, h, true)?;
            self.aplicar_nucleo(s, 1 << h)?;
        }
        self.canales.superpuesto(s.regs, h, capa.as_ref())?;
        if evo && antes && capa.is_none() {
            self.esperar_vsync(s, h)?;
            self.canales.reservar_superpuesto(s.regs, h, false)?;
            self.aplicar_nucleo(s, 1 << h)?;
        }
        Ok(())
    }

    pub fn aplicar(
        &mut self,
        s: &mut Soporte<'_>,
        cambios: &[CambioPantalla],
        cuando: Cuando,
        bufers: Bufers<'_>,
    ) -> Result<(), Fallo> {
        let en_vsync = match cuando {
            Cuando::Ahora => false,
            Cuando::EnVsync => true,
            Cuando::ConAviso(_) => return Err(Fallo::no_soportado("avisar cuándo entra un cambio")),
            Cuando::Inmediato => return Err(Fallo::no_soportado("cambiar en medio de un cuadro")),
        };
        let obra = self.armar(s, cambios, bufers)?;
        if obra.nuevas.iter().flatten().any(|a| a.encaje.is_some_and(|e| e.fuente != e.tamano)) {
            self.abrir(s)?;
            self.validar_escala(s, &obra)?;
        }
        let (soltar, encender) = (obra.soltar, obra.encender);
        let antes = self.activas.clone();
        // Si nada era del módulo, volver es volver a lo del firmware.
        let primera = antes.iter().all(Option::is_none);
        let Err(mut fallo) = self.hacer(s, obra, bufers, en_vsync) else { return Ok(()) };
        if primera {
            for f in self.restaurar(s) {
                fallo.texto.push_str(&format!("; y al volver a lo del firmware: {}", f.texto));
            }
        } else if soltar | encender != 0 {
            let volver = Obra {
                nuevas: antes,
                soltar: (0..4u8).filter(|&h| self.activas[usize::from(h)].is_some()).fold(0, |m, h| m | 1 << h)
                    & (soltar | encender),
                encender: 0,
                imagen: 0,
                superpuesto: 0,
                cursor: 0,
                color: 0,
            };
            let encender = (0..4u8)
                .filter(|&h| volver.nuevas[usize::from(h)].is_some())
                .fold(0, |m, h| m | 1 << h)
                & (soltar | encender);
            let volver = Obra { encender, ..volver };
            if let Err(f) = self.hacer(s, volver, bufers, false) {
                fallo.texto.push_str(&format!("; y al volver a lo anterior: {}", f.texto));
            }
        }
        Err(fallo)
    }

    /// Vuelve cuando la pantalla ya no lee la imagen quitada.
    pub fn terminar_cambio(&mut self, s: &mut Soporte<'_>, id: u32) -> Result<(), Fallo> {
        let Some(h) = self.cabeza_de(id) else { return Ok(()) };
        self.esperar_vsync(s, h)?;
        self.esperar_vsync(s, h)
    }

    pub fn mover_cursor(&mut self, s: &mut Soporte<'_>, id: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let h = self.cabeza_de(id).ok_or_else(|| argumento(format!("el conector {id} no está encendido")))?;
        if let Some(a) = self.activas[usize::from(h)].as_mut() {
            a.posicion = (x, y);
        }
        self.colocar_puntero(s, h);
        Ok(())
    }

    /// Espera a que la cabeza entre en el próximo blanqueo.
    fn esperar_vsync(&self, s: &Soporte<'_>, h: u8) -> Result<(), Fallo> {
        let i = usize::from(h);
        let t = self.activas[i]
            .as_ref()
            .map(|a| a.tiempos)
            .or_else(|| self.heredadas[i].map(|x| x.tiempos))
            .ok_or_else(|| argumento(format!("la cabeza {h} está apagada")))?;
        let generacion = self.canales.generacion;
        let visible = || {
            let linea = motor::linea(s.regs, generacion, h);
            // En entrelazado, cualquiera de los dos campos.
            linea > t.v_blanco_fin && linea <= t.v_blanco_inicio
                || t.entrelazado && linea > t.v_blanco2_fin && linea <= t.v_blanco2_inicio
        };
        if !espera::hasta(100_000, visible) || !espera::hasta(100_000, || !visible()) {
            return Err(Fallo::plazo(&format!(
                "la cabeza {h} no barre (línea {})",
                motor::linea(s.regs, generacion, h)
            )));
        }
        Ok(())
    }

    pub fn vsync(&mut self, s: &mut Soporte<'_>, id: u32) -> Result<(), Fallo> {
        let h = self.cabeza_de(id).ok_or_else(|| argumento(format!("el conector {id} no está encendido")))?;
        self.esperar_vsync(s, h)
    }

    // --- Lo que dejó el firmware ----------------------------------------------------------

    /// Halla en la VRAM la imagen del firmware dejando una marca en ella.
    pub fn buscar_firmware(&mut self, s: &mut Soporte<'_>, memoria: &Memoria, info: &InfoPantalla) -> Result<(), Fallo> {
        let formato = match info.formato {
            0 => formato::A8B8G8R8,
            1 => formato::A8R8G8B8,
            _ => return Err(Fallo::no_soportado("volver a una imagen del firmware con máscaras de color propias")),
        };
        let paso = info.pixeles_por_linea.checked_mul(4).ok_or_else(|| argumento("imagen del firmware imposible"))?;
        if info.ancho == 0 || info.alto == 0 || paso % 256 != 0 {
            return Err(Fallo::no_soportado(&format!("volver a una imagen del firmware de {paso} bytes por línea")));
        }
        let ultimo = u64::from(info.alto - 1) * u64::from(paso) + u64::from(info.ancho - 1) * 4;
        let mut viejo = [0u8; 4];
        memoria.leer(ultimo, &mut viejo).map_err(|e| Fallo::sistema("MemoriaLeer", e))?;
        let marcar = |v: u32| memoria.escribir(ultimo, &v.to_le_bytes()).map_err(|e| Fallo::sistema("MemoriaEscribir", e));
        let marcas = [0x5a3c_91e7u32, 0x1e86_c35a];
        let mut hallada = None;
        marcar(marcas[0])?;
        for base in (0..64u64 << 20).step_by(0x1000) {
            if mem::leer32(s.regs, base + ultimo) != marcas[0] {
                continue;
            }
            marcar(marcas[1])?;
            let es = mem::leer32(s.regs, base + ultimo) == marcas[1];
            marcar(marcas[0])?;
            if es {
                hallada = Some(base);
                break;
            }
        }
        marcar(u32::from_le_bytes(viejo))?;
        let direccion = hallada.ok_or_else(|| {
            Fallo::no_soportado("volver a la imagen del firmware: no está en los primeros 64 MiB de la VRAM")
        })?;
        self.firmware = Some(Imagen { direccion, ancho: info.ancho, alto: info.alto, paso, formato });
        Ok(())
    }

    /// Alguna cabeza muestra la imagen del firmware.
    pub fn muestra_firmware(&self) -> bool {
        (0..4u8).any(|h| {
            let i = usize::from(h);
            match &self.activas[i] {
                Some(a) => a.imagen.is_some_and(|(id, _)| id == 0),
                None => self.tocadas & (1 << h) == 0 && self.heredadas[i].is_some(),
            }
        })
    }

    /// Quita punteros y color propio y vuelve a lo que dejó el firmware.
    pub fn restaurar(&mut self, s: &mut Soporte<'_>) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        // Los concentradores vuelven a un solo flujo antes que nada.
        for padre in self.ramas.redes() {
            let ramas: Vec<u32> = self.ramas.lista.iter().filter(|r| r.padre == padre).map(|r| r.id).collect();
            let mut avisos = Vec::new();
            self.soltar_ramas(s, &ramas, &mut avisos);
            fallos.extend(avisos.into_iter().map(Fallo::protocolo));
            let cerrada = self.conector(padre).map(Conector::clone).and_then(|c| self.ramas.cerrar(s, &c));
            if let Err(f) = cerrada {
                fallos.push(f.en("volver el concentrador a un solo flujo"));
            }
        }
        let tocadas = self.tocadas;
        if tocadas == 0 {
            return fallos;
        }
        let nuevas = self.activas.clone();
        let mut obra = Obra { nuevas, soltar: 0, encender: 0, imagen: 0, superpuesto: 0, cursor: 0, color: 0 };
        for h in 0..4u8 {
            let i = usize::from(h);
            let bit = 1u8 << h;
            if tocadas & bit == 0 {
                continue;
            }
            if self.activas[i].is_some() {
                obra.soltar |= bit;
            }
            obra.nuevas[i] = None;
        }
        // Las pantallas del firmware, con su modo y su imagen.
        for h in 0..4u8 {
            let i = usize::from(h);
            let bit = 1u8 << h;
            let Some(x) = self.heredadas[i].filter(|_| tocadas & bit != 0) else { continue };
            let Some(imagen) = self.firmware.or(x.imagen) else {
                fallos.push(Fallo::no_soportado("volver a la pantalla del firmware: no se sabe dónde está su imagen"));
                continue;
            };
            let monitor = self.conector(x.conector).ok().and_then(|c| c.edid(s.regs, s.chip).ok());
            let leido = monitor.as_deref().and_then(|b| Edid::leer(b).ok());
            let senal = self.senal_de(&x.conexion.salida, leido.as_ref());
            let bits = match self.conector(x.conector) {
                Ok(c) => self.bits_para(c, &x.conexion.salida, 0, leido.as_ref(), x.modo.reloj_khz),
                Err(_) => 8,
            };
            obra.nuevas[i] = Some(Activa {
                conector: x.conector,
                conexion: x.conexion,
                modo: x.modo,
                tiempos: x.tiempos,
                senal,
                bits,
                color: Color { bits, ycc: 0, medio: false },
                colorimetria: Colorimetria::Normal,
                hdr: None,
                dp: None,
                imagen: Some((0, imagen)),
                encaje: None,
                matriz: None,
                superpuesto: None,
                cursor: None,
                posicion: (0, 0),
                gama: None,
                monitor,
                sonido: false,
            });
            obra.encender |= bit;
        }
        let sin_bufers = |_: u32| -> Result<Bufer, Fallo> { Err(argumento("al restaurar no hay búferes")) };
        if let Err(f) = self.hacer(s, obra, &sin_bufers, false) {
            fallos.push(f.en("restaurar la pantalla"));
        }
        fallos
    }

    // --- Sonido y brillo ------------------------------------------------------------------

    pub fn encender_audio(&mut self, s: &mut Soporte<'_>, id: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let h = self.cabeza_de(id).ok_or_else(|| argumento(format!("el conector {id} no está encendido")))?;
        let volta = self.canales.generacion == Generacion::NvDisplay;
        let a = self.activas[usize::from(h)]
            .as_mut()
            .ok_or_else(|| argumento("el sonido va por una pantalla que encienda el módulo"))?;
        if !a.senal.lleva_sonido() {
            return Err(Fallo::no_soportado("el sonido por un cable sin audio"));
        }
        let datos = edid::eld(monitor, a.senal == TipoSenal::Hdmi);
        let c = a.conexion;
        if a.senal == TipoSenal::DisplayPort {
            sor::dp_sonido(s.regs, volta, h, true)?;
        }
        sor::hda_pantalla(s.regs, volta, c.codificador.id, h, Some(&datos));
        a.sonido = true;
        Ok(())
    }

    pub fn apagar_audio(&mut self, s: &mut Soporte<'_>, id: u32) {
        let Some(h) = self.cabeza_de(id) else { return };
        let volta = self.canales.generacion == Generacion::NvDisplay;
        let Some(a) = self.activas[usize::from(h)].as_mut() else { return };
        if !a.sonido {
            return;
        }
        a.sonido = false;
        sor::hda_pantalla(s.regs, volta, a.conexion.codificador.id, h, None);
        if a.senal == TipoSenal::DisplayPort
            && let Err(f) = sor::dp_sonido(s.regs, volta, h, false)
        {
            s.avisos.push(f.texto);
        }
    }

    /// Los registros del PWM de la luz del SOR que alimenta al panel.
    fn pwm(&self, s: &Soporte<'_>, id: u32) -> Option<(usize, u32)> {
        let h = self.cabeza_de(id)?;
        let i = usize::from(h);
        let conexion = self.activas[i]
            .as_ref()
            .map(|a| a.conexion)
            .or_else(|| self.heredadas[i].map(|x| x.conexion))?;
        let base = 0x61_c080 + usize::from(conexion.codificador.id) * 0x800;
        let divisor = s.regs.leer32(base) & 0x00ff_ffff;
        (divisor != 0).then_some((base + 4, divisor))
    }

    /// El brillo por AUX del panel, si lo admite.
    fn brillo_aux(&mut self, s: &mut Soporte<'_>, id: u32) -> Option<Brillo> {
        if let Some(b) = self.brillos.get(&id) {
            return Some(*b);
        }
        let c = self.conector(id).ok()?;
        let mut aux = c.aux(s.regs, s.chip)?;
        let caps = Capacidades::leer(&mut aux, true).ok()?;
        let b = Brillo::tomar(&mut aux, caps.edp).ok().flatten()?;
        self.brillos.insert(id, b);
        Some(b)
    }

    pub fn brillo(&mut self, s: &mut Soporte<'_>, id: u32) -> Result<u16, Fallo> {
        if !self.fisico(id)?.panel() {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        if let Some(b) = self.brillo_aux(s, id) {
            let c = self.conector(id)?;
            let mut aux = c.aux(s.regs, s.chip).ok_or_else(|| Fallo::no_soportado("el panel no tiene AUX"))?;
            return b.leer(&mut aux);
        }
        let (registro, divisor) = self.pwm(s, id).ok_or_else(|| Fallo::no_soportado("el brillo de este panel"))?;
        let ciclo = (s.regs.leer32(registro) & 0x00ff_ffff).min(divisor);
        Ok((u64::from(ciclo) * 65_535 / u64::from(divisor)) as u16)
    }

    pub fn fijar_brillo(&mut self, s: &mut Soporte<'_>, id: u32, brillo: u16) -> Result<(), Fallo> {
        if !self.fisico(id)?.panel() {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        if let Some(b) = self.brillo_aux(s, id) {
            let c = self.conector(id)?;
            let mut aux = c.aux(s.regs, s.chip).ok_or_else(|| Fallo::no_soportado("el panel no tiene AUX"))?;
            let aux: &mut dyn Aux = &mut aux;
            return b.encender(aux, brillo);
        }
        let (registro, divisor) = self.pwm(s, id).ok_or_else(|| Fallo::no_soportado("el brillo de este panel"))?;
        let ciclo = (u64::from(brillo) * u64::from(divisor) / 65_535) as u32;
        s.regs.escribir32(registro, 0xc000_0000 | ciclo);
        Ok(())
    }

    // --- Vida -----------------------------------------------------------------------------

    /// Apaga las cabezas que muestran alguno de estos monitores.
    fn soltar_ramas(&mut self, s: &mut Soporte<'_>, ramas: &[u32], avisos: &mut Vec<String>) {
        let mascara = (0..4u8)
            .filter(|&h| self.activas[usize::from(h)].as_ref().is_some_and(|a| ramas.contains(&a.conector)))
            .fold(0u8, |m, h| m | 1 << h);
        if mascara != 0
            && let Err(f) = self.soltar(s, mascara)
        {
            avisos.push(format!("MST: al apagar un monitor que se fue: {}", f.texto));
        }
    }

    /// Si el conector tiene un concentrador MST, lo abre: antes apaga lo que
    /// muestre en un solo flujo.
    fn abrir_red(&mut self, s: &mut Soporte<'_>, c: &Conector) -> Result<bool, Fallo> {
        if !c.es_displayport(s.regs, s.chip) {
            return Ok(false);
        }
        let Some(mut aux) = c.aux(s.regs, s.chip) else { return Ok(false) };
        let caps = Capacidades::leer(&mut aux, false)?;
        if !caps.mst {
            return Ok(false);
        }
        if let Some(h) = self.cabeza_de(c.id) {
            self.abrir(s)?;
            self.soltar(s, 1 << h)?;
        }
        self.ramas.abrir(s, c, caps)?;
        Ok(true)
    }

    /// Mira los concentradores: los abre al enchufarlos, los quita al sacarlos y
    /// sigue sus avisos. `true` si cambiaron los conectores.
    fn vigilar_redes(&mut self, s: &mut Soporte<'_>, avisos: &mut Vec<String>) -> bool {
        let volta = self.canales.generacion == Generacion::NvDisplay;
        let externos: Vec<Conector> = self
            .conectores
            .iter()
            .filter(|c| !c.panel() && c.salida(TipoSalida::Dp).is_some())
            .cloned()
            .collect();
        let mut cambio = false;
        for c in externos {
            let tiene = self.ramas.hay_red(c.id) || self.ramas.lista.iter().any(|r| r.padre == c.id);
            if !c.conectado(s.regs, s.chip) {
                self.ramas.olvidar(c.id);
                if tiene {
                    let ramas: Vec<u32> = self.ramas.lista.iter().filter(|r| r.padre == c.id).map(|r| r.id).collect();
                    self.soltar_ramas(s, &ramas, avisos);
                    self.ramas.quitar(c.id);
                    cambio = true;
                }
                continue;
            }
            if self.ramas.hay_red(c.id) {
                match self.ramas.atender(s, &c) {
                    Ok(true) => {
                        let idas = self.ramas.idas(c.id);
                        self.soltar_ramas(s, &idas, avisos);
                        self.ramas.repasar(c.id);
                        cambio = true;
                    }
                    Ok(false) => {}
                    Err(f) => avisos.push(format!("MST en el conector {}: {}", c.id, f.texto)),
                }
                match self.ramas.reentrenar(s, volta, &c) {
                    Ok(true) => avisos.push(format!("el enlace MST del conector {} se había caído: vuelto a entrenar", c.id)),
                    Ok(false) => {}
                    Err(f) => avisos.push(format!("el enlace MST del conector {} se cayó y no vuelve: {}", c.id, f.texto)),
                }
            } else if self.ramas.mirar(c.id) {
                match self.abrir_red(s, &c) {
                    Ok(abierta) => cambio |= abierta,
                    Err(f) => avisos.push(format!("MST en el conector {}: {}", c.id, f.texto)),
                }
            }
        }
        cambio
    }

    /// Los concentradores, y los enlaces DisplayPort caídos vueltos a entrenar.
    /// Da además si cambiaron los conectores.
    pub fn vigilar(&mut self, s: &mut Soporte<'_>) -> (Vec<String>, bool) {
        let mut avisos = Vec::new();
        let cambio = self.vigilar_redes(s, &mut avisos);
        for h in 0..4u8 {
            let i = usize::from(h);
            let Some(mut a) = self.activas[i].clone() else { continue };
            let Some((e, _)) = a.dp else { continue };
            let Ok(c) = self.conector(a.conector) else { continue };
            if !c.conectado(s.regs, s.chip) || dp::sano(s, c, &e) {
                continue;
            }
            match self.preparar_salida(s, h, &mut a) {
                Ok(()) => avisos.push(format!("el enlace DisplayPort de la cabeza {h} se había caído: vuelto a entrenar")),
                Err(f) => avisos.push(format!("el enlace DisplayPort de la cabeza {h} se cayó y no vuelve: {}", f.texto)),
            }
            self.activas[i] = Some(a);
        }
        (avisos, cambio)
    }

    /// Antes de dormir: apaga todo.
    pub fn suspender(&mut self, s: &mut Soporte<'_>) -> Vec<String> {
        let mut avisos = Vec::new();
        let encendidas = (0..4u8)
            .filter(|&h| {
                let i = usize::from(h);
                self.activas[i].is_some() || (self.tocadas & (1 << h) == 0 && self.heredadas[i].is_some())
            })
            .fold(0u8, |m, h| m | 1 << h);
        if encendidas != 0 {
            let r = self.abrir(s).and_then(|()| self.soltar(s, encendidas));
            match r {
                Ok(()) => avisos.push(String::from("pantallas apagadas")),
                Err(f) => avisos.push(format!("FALLO al apagar las pantallas: {}", f.texto)),
            }
        }
        for f in self.canales.cerrar(s.regs) {
            avisos.push(format!("FALLO al cerrar los canales de la pantalla: {}", f.texto));
        }
        // Lo que el firmware dejó encendido no vuelve solo al despertar.
        self.tocadas = 0x0f;
        self.activas = [const { None }; 4];
        avisos
    }

    /// Despertó: la VRAM y los registros de la pantalla se perdieron.
    pub fn reanudar(&mut self, s: &mut Soporte<'_>) {
        self.canales.rehacer(s.regs);
        self.brillos.clear();
        self.ramas.olvidar_todo();
    }

    pub fn describir_estado(&self, regs: &controlador::pci::mmio::Registros) -> Vec<String> {
        let mut lineas: Vec<String> = self.conectores.iter().map(Conector::describir).collect();
        for h in 0..4u8 {
            let i = usize::from(h);
            if let Some(a) = &self.activas[i] {
                let dp = a.dp.map_or(String::new(), |(e, _)| {
                    format!(", DP {} carriles a {} kHz", e.carriles, e.velocidad.simbolo_khz)
                });
                let color = match (a.color.ycc, a.color.medio) {
                    (0, _) => "RGB",
                    (_, true) => "YCbCr 4:2:2",
                    _ => "YCbCr 4:4:4",
                };
                let hdr = if a.hdr.is_some() { ", HDR" } else { "" };
                lineas.push(format!(
                    "cabeza {h}: conector {}, {}×{} a {} kHz, {:?} {color} {} bits{hdr}, SOR {}{dp}",
                    a.conector, a.modo.ancho, a.modo.alto, a.modo.reloj_khz, a.senal, a.bits, a.conexion.codificador.id
                ));
            } else if let Some(x) = &self.heredadas[i] {
                lineas.push(format!(
                    "cabeza {h}: como la dejó el firmware, conector {}, {}×{}",
                    x.conector, x.modo.ancho, x.modo.alto
                ));
            }
        }
        lineas.extend(self.ramas.describir());
        if self.canales.abiertos() {
            lineas.push(self.canales.describir(regs));
        }
        lineas
    }
}
