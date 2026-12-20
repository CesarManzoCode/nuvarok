//! Recorrido de un códec: grupos de función, widgets, conexiones,
//! capacidades de amplificadores y configuración por defecto de los pines.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::Duracion;

use crate::controlador::Controlador;
use crate::fallo::Fallo;
use crate::registros::*;

/// Un amplificador: capacidades según `P_CAP_AMP_*`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Amp {
    pub presente: bool,
    pub caps: u32,
}

impl Amp {
    /// Valor crudo que equivale a 0 dB.
    pub fn desplazamiento(&self) -> u32 {
        self.caps & 0x7f
    }
    /// Pasos de ganancia (el valor crudo va de 0 a este número).
    pub fn pasos(&self) -> u32 {
        (self.caps >> 8) & 0x7f
    }
    /// Tamaño de un paso en cuartos de decibel.
    pub fn paso_cuartos_db(&self) -> u32 {
        ((self.caps >> 16) & 0x7f) + 1
    }
    pub fn puede_silenciar(&self) -> bool {
        self.caps & (1 << 31) != 0
    }
    /// Tiene ganancia que se pueda mover.
    pub fn ajustable(&self) -> bool {
        self.presente && self.pasos() > 0
    }
    /// Valor crudo para un volumen de 0 a 100: llega a 0 dB y no más.
    pub fn crudo_para(&self, volumen: u32) -> u32 {
        let tope = if self.desplazamiento() > 0 { self.desplazamiento() } else { self.pasos() };
        ((volumen.min(100) * tope) + 50) / 100
    }
    /// Decibeles (décimas) de un valor crudo.
    pub fn decimas_db(&self, crudo: u32) -> i32 {
        (crudo as i32 - self.desplazamiento() as i32) * self.paso_cuartos_db() as i32 * 25 / 10
    }
}

#[derive(Clone, Debug, Default)]
pub struct InfoPin {
    pub caps: u32,
    /// Configuración por defecto (`V_LEER_CONFIG_PREDETERMINADA`).
    pub config: u32,
}

impl InfoPin {
    /// Conectividad del puerto: 0 jack, 1 ninguno, 2 función fija, 3 ambos.
    pub fn conectividad(&self) -> u8 {
        (self.config >> 30) as u8
    }
    pub fn ubicacion(&self) -> u8 {
        ((self.config >> 24) & 0x3f) as u8
    }
    /// Dispositivo por defecto: 0 salida de línea, 1 altavoz, 2 audífonos, … 0xA micrófono.
    pub fn dispositivo(&self) -> u8 {
        ((self.config >> 20) & 0xf) as u8
    }
    pub fn tipo_conexion(&self) -> u8 {
        ((self.config >> 16) & 0xf) as u8
    }
    pub fn color(&self) -> u8 {
        ((self.config >> 12) & 0xf) as u8
    }
    pub fn asociacion(&self) -> u8 {
        ((self.config >> 4) & 0xf) as u8
    }
    pub fn secuencia(&self) -> u8 {
        (self.config & 0xf) as u8
    }
    pub fn sin_conexion(&self) -> bool {
        self.conectividad() == 1
    }
    pub fn es_hdmi_dp(&self) -> bool {
        self.caps & (caps_pin::HDMI | caps_pin::DISPLAYPORT) != 0
    }
    pub fn puede_salir(&self) -> bool {
        self.caps & caps_pin::SALIDA != 0
    }
    pub fn puede_entrar(&self) -> bool {
        self.caps & caps_pin::ENTRADA != 0
    }
    pub fn detecta_presencia(&self) -> bool {
        self.caps & caps_pin::DETECTA_PRESENCIA != 0
    }
    pub fn es_dispositivo_de_salida(&self) -> bool {
        matches!(self.dispositivo(), 0 | 1 | 2 | 4 | 5)
    }
    pub fn es_dispositivo_de_entrada(&self) -> bool {
        matches!(self.dispositivo(), 3 | 8 | 9 | 0xa | 0xc | 0xd)
    }
}

#[derive(Clone, Debug, Default)]
pub struct InfoConversor {
    /// Bit n = `FRECUENCIAS[n]` (bits 0..11 de `P_PCM`).
    pub frecuencias: u32,
    /// Bit n = `PROFUNDIDADES[n]` (bits 16..20 de `P_PCM`).
    pub profundidades: u32,
    /// `P_FORMATOS`: bit 0 PCM, bit 1 real de 32 bits, bit 2 AC-3.
    pub formatos: u32,
}

#[derive(Clone, Debug)]
pub struct Widget {
    pub nid: u16,
    pub tipo: u8,
    pub caps: u32,
    pub conexiones: Vec<u16>,
    pub amp_entrada: Amp,
    pub amp_salida: Amp,
    pub pin: Option<InfoPin>,
    pub conversor: Option<InfoConversor>,
}

impl Widget {
    /// Canales máximos (bits 15:13 y bit 0 de las capacidades).
    pub fn canales(&self) -> u32 {
        ((((self.caps >> 13) & 7) << 1) | (self.caps & 1)) + 1
    }
    pub fn es_digital(&self) -> bool {
        self.caps & caps_widget::DIGITAL != 0
    }
    pub fn admite_no_solicitada(&self) -> bool {
        self.caps & caps_widget::NO_SOLICITADA != 0
    }
    pub fn tiene_control_potencia(&self) -> bool {
        self.caps & caps_widget::POTENCIA != 0
    }
}

#[derive(Clone, Debug)]
pub struct Codec {
    pub direccion: u8,
    pub vendedor: u32,
    pub revision: u32,
    /// Grupos de función (nid, tipo).
    pub grupos: Vec<(u16, u8)>,
    /// Grupo de función de audio.
    pub grupo_audio: Option<u16>,
    pub widgets: Vec<Widget>,
    /// Lo que no salió bien al recorrerlo (verbos sin respuesta, etc.).
    pub avisos: Vec<String>,
}

impl Codec {
    pub fn widget(&self, nid: u16) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.nid == nid)
    }

    pub fn nombre_vendedor(&self) -> String {
        format!("{:04x}:{:04x}", self.vendedor >> 16, self.vendedor & 0xffff)
    }

    /// Después de reiniciar el controlador el códec también perdió su estado:
    /// comprueba que sigue siendo el mismo (vendedor) y vuelve a dejar en D0 el
    /// grupo de audio y cada widget con control de potencia, como al
    /// recorrerlo. Devuelve lo que no salió bien.
    pub fn reponer(&self, ctl: &mut Controlador) -> Result<Vec<String>, Fallo> {
        let d = self.direccion;
        let mut avisos: Vec<String> = Vec::new();
        let mut vendedor = 0;
        let mut ultimo = String::new();
        for _ in 0..INTENTOS * 2 {
            match ctl.parametro(d, 0, P_VENDEDOR) {
                Ok(v) if v != 0 && v != 0xffff_ffff => {
                    vendedor = v;
                    break;
                }
                Ok(v) => ultimo = format!("devolvió {:#x}", v),
                Err(f) => ultimo = f.texto,
            }
            nv::hilo::dormir(Duracion::desde_ms(10));
        }
        if vendedor == 0 {
            return Err(Fallo::hardware(format!("el códec {} no dice su vendedor al reanudar: {}", d, ultimo)));
        }
        if vendedor != self.vendedor {
            return Err(Fallo::hardware(format!(
                "el códec {} dice ahora el vendedor {:#010x} y era {:#010x}: no es el mismo, no se usa",
                d, vendedor, self.vendedor
            )));
        }
        if let Some(fg) = self.grupo_audio {
            if let Err(f) = ctl.v12(d, fg, V_FIJAR_POTENCIA, 0) {
                avisos.push(format!("no se pudo poner el grupo {:#04x} en D0: {}", fg, f.texto));
            }
            let fin = nv::tiempo::Instante::ahora().mas(Duracion::desde_ms(200));
            loop {
                match ctl.v12(d, fg, V_LEER_POTENCIA, 0) {
                    Ok(e) if (e >> 4) & 0xf == 0 => break,
                    Ok(_) => {}
                    Err(f) => {
                        avisos.push(format!("el estado de potencia del grupo {:#04x} no se lee: {}", fg, f.texto));
                        break;
                    }
                }
                if fin.vencido() {
                    avisos.push(format!("el grupo {:#04x} no llegó a D0 en 200 ms", fg));
                    break;
                }
                nv::hilo::dormir(Duracion::desde_ms(5));
            }
        }
        for w in self.widgets.iter().filter(|w| w.caps & caps_widget::POTENCIA != 0) {
            if let Err(f) = ctl.v12(d, w.nid, V_FIJAR_POTENCIA, 0) {
                avisos.push(format!("widget {:#04x}: no se pudo poner en D0: {}", w.nid, f.texto));
            }
        }
        Ok(avisos)
    }

    /// Recorre el códec `direccion`. Los verbos sin respuesta no detienen el
    /// recorrido: se anotan en `avisos` y se sigue, salvo que fallen seguidos.
    pub fn recorrer(ctl: &mut Controlador, direccion: u8) -> Result<Codec, Fallo> {
        let mut avisos: Vec<String> = Vec::new();
        // Tras el reinicio el primer verbo a veces llega antes de que el códec esté listo.
        let mut vendedor = 0;
        let mut ultimo = None;
        for _ in 0..INTENTOS * 2 {
            match ctl.parametro(direccion, 0, P_VENDEDOR) {
                Ok(v) if v != 0 && v != 0xffff_ffff => {
                    vendedor = v;
                    break;
                }
                Ok(v) => ultimo = Some(format!("devolvió {:#x}", v)),
                Err(f) => ultimo = Some(f.texto),
            }
            nv::hilo::dormir(Duracion::desde_ms(10));
        }
        if vendedor == 0 {
            return Err(Fallo::hardware(format!(
                "el códec {} no dice su vendedor (nodo 0, parámetro 0): {}",
                direccion,
                ultimo.unwrap_or_default()
            )));
        }
        let revision = ctl.parametro(direccion, 0, P_REVISION).unwrap_or(0);
        let nodos = ctl.parametro(direccion, 0, P_NODOS).map_err(|f| f.en("nodos raíz"))?;
        let (primero, cantidad) = (((nodos >> 16) & 0xff) as u16, (nodos & 0xff) as u16);
        let mut c = Codec { direccion, vendedor, revision, grupos: Vec::new(), grupo_audio: None, widgets: Vec::new(), avisos: Vec::new() };
        let mut seguidos = 0;
        for fg in primero..primero.saturating_add(cantidad) {
            let tipo = match ctl.parametro(direccion, fg, P_TIPO_GRUPO) {
                Ok(t) => (t & 0xff) as u8,
                Err(f) => {
                    avisos.push(f.texto);
                    continue;
                }
            };
            c.grupos.push((fg, tipo));
            if tipo != 1 {
                continue;
            }
            if c.grupo_audio.is_none() {
                c.grupo_audio = Some(fg);
                c.recorrer_audio(ctl, fg, &mut avisos, &mut seguidos)?;
            }
        }
        c.avisos = avisos;
        Ok(c)
    }

    fn recorrer_audio(
        &mut self,
        ctl: &mut Controlador,
        fg: u16,
        avisos: &mut Vec<String>,
        seguidos: &mut usize,
    ) -> Result<(), Fallo> {
        let d = self.direccion;
        // Despertar el grupo: D0 y esperar a que el estado real llegue.
        if let Err(f) = ctl.v12(d, fg, V_FIJAR_POTENCIA, 0) {
            avisos.push(format!("no se pudo poner el grupo {:#04x} en D0: {}", fg, f.texto));
        }
        let fin = nv::tiempo::Instante::ahora().mas(Duracion::desde_ms(200));
        loop {
            match ctl.v12(d, fg, V_LEER_POTENCIA, 0) {
                Ok(e) if (e >> 4) & 0xf == 0 => break,
                Ok(_) => {}
                Err(f) => {
                    avisos.push(format!("el estado de potencia del grupo {:#04x} no se lee: {}", fg, f.texto));
                    break;
                }
            }
            if fin.vencido() {
                avisos.push(format!("el grupo {:#04x} no llegó a D0 en 200 ms", fg));
                break;
            }
            nv::hilo::dormir(Duracion::desde_ms(5));
        }
        // Valores por defecto del grupo: amplificadores y formatos.
        let amp_ent_def = ctl.parametro(d, fg, P_CAP_AMP_ENTRADA).unwrap_or(0);
        let amp_sal_def = ctl.parametro(d, fg, P_CAP_AMP_SALIDA).unwrap_or(0);
        let pcm_def = ctl.parametro(d, fg, P_PCM).unwrap_or(0);
        let formatos_def = ctl.parametro(d, fg, P_FORMATOS).unwrap_or(0);
        let nodos = ctl.parametro(d, fg, P_NODOS).map_err(|f| f.en("widgets del grupo de audio"))?;
        let (primero, cantidad) = (((nodos >> 16) & 0xff) as u16, (nodos & 0xff) as u16);
        for nid in primero..primero.saturating_add(cantidad) {
            if *seguidos >= 8 {
                return Err(Fallo::hardware(format!(
                    "ocho verbos seguidos sin respuesta al recorrer el códec {}: se deja en el widget {:#04x}",
                    d, nid
                )));
            }
            let caps = match ctl.parametro(d, nid, P_CAPS_WIDGET) {
                Ok(v) => {
                    *seguidos = 0;
                    v
                }
                Err(f) => {
                    *seguidos += 1;
                    avisos.push(format!("widget {:#04x}: {}", nid, f.texto));
                    continue;
                }
            };
            let tipo = ((caps >> 20) & 0xf) as u8;
            let amp = |ctl: &mut Controlador, presente: bool, parametro: u32, por_defecto: u32| -> Amp {
                if !presente {
                    return Amp::default();
                }
                let caps_amp = if caps & caps_widget::AMP_PROPIO != 0 {
                    ctl.parametro(d, nid, parametro).unwrap_or(0)
                } else {
                    por_defecto
                };
                Amp { presente: true, caps: caps_amp }
            };
            let amp_entrada = amp(ctl, caps & caps_widget::AMP_ENTRADA != 0, P_CAP_AMP_ENTRADA, amp_ent_def);
            let amp_salida = amp(ctl, caps & caps_widget::AMP_SALIDA != 0, P_CAP_AMP_SALIDA, amp_sal_def);
            let conexiones = if caps & caps_widget::LISTA_CONEXION != 0 {
                match leer_conexiones(ctl, d, nid) {
                    Ok(l) => l,
                    Err(f) => {
                        avisos.push(format!("widget {:#04x}: lista de conexiones: {}", nid, f.texto));
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            let mut pin = None;
            let mut conversor = None;
            match tipo {
                tipo_widget::PIN => {
                    let caps_p = ctl.parametro(d, nid, P_CAPS_PIN).unwrap_or(0);
                    let config = ctl.v12(d, nid, V_LEER_CONFIG_PREDETERMINADA, 0).unwrap_or(0);
                    pin = Some(InfoPin { caps: caps_p, config });
                }
                tipo_widget::CONVERSOR_SALIDA | tipo_widget::CONVERSOR_ENTRADA => {
                    let (pcm, formatos) = if caps & caps_widget::FORMATO_PROPIO != 0 {
                        (ctl.parametro(d, nid, P_PCM).unwrap_or(0), ctl.parametro(d, nid, P_FORMATOS).unwrap_or(0))
                    } else {
                        (pcm_def, formatos_def)
                    };
                    conversor = Some(InfoConversor { frecuencias: pcm & 0xfff, profundidades: (pcm >> 16) & 0x1f, formatos });
                }
                _ => {}
            }
            if caps & caps_widget::POTENCIA != 0 {
                let _ = ctl.v12(d, nid, V_FIJAR_POTENCIA, 0);
            }
            self.widgets.push(Widget { nid, tipo, caps, conexiones, amp_entrada, amp_salida, pin, conversor });
        }
        Ok(())
    }
}

/// Lista de conexiones de un widget, con los rangos abiertos.
fn leer_conexiones(ctl: &mut Controlador, codec: u8, nid: u16) -> Result<Vec<u16>, Fallo> {
    let largo = ctl.parametro(codec, nid, P_LARGO_CONEXION)?;
    let larga = largo & 0x80 != 0;
    let n = (largo & 0x7f) as usize;
    let (por_respuesta, bits) = if larga { (2usize, 16u32) } else { (4usize, 8u32) };
    let mut lista: Vec<u16> = Vec::new();
    let mut previa: Option<u16> = None;
    let mut i = 0;
    while i < n && lista.len() < 128 {
        let r = ctl.v12(codec, nid, V_LEER_CONEXION, i as u32)?;
        for k in 0..por_respuesta {
            if i + k >= n {
                break;
            }
            let entrada = (r >> (bits * k as u32)) & ((1 << bits) - 1);
            let rango = entrada & (1 << (bits - 1)) != 0;
            let valor = (entrada & ((1 << (bits - 1)) - 1)) as u16;
            if rango {
                if let Some(p) = previa {
                    for v in (p + 1)..=valor {
                        if lista.len() < 128 {
                            lista.push(v);
                        }
                    }
                } else {
                    lista.push(valor);
                }
            } else {
                lista.push(valor);
            }
            previa = Some(valor);
        }
        i += por_respuesta;
    }
    Ok(lista)
}
