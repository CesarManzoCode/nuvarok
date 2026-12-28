//! El transporte: las colas, la sesión FUSE y cada pedido con su respuesta. Va
//! un pedido a la vez y se espera mirando la cola.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun_virtio::{Cola, Trozo, config32, negociar};
use controlador::buses::virtio::AparatoVirtio;
use controlador::pci::{Coherente, Dma};
use controlador::{Avisos, Causa, Fallo, espera};

const AVISO_URGENTE: u32 = 0;
const AVISO_PEDIDOS: u32 = 1;
const COLA_URGENTE: u16 = 0;
const COLA_PEDIDOS: u16 = 1;
const ENTRADAS: u16 = 8;

/// Lo que se lee o escribe de un archivo en un pedido.
pub const TROZO: usize = 32 * 1024;
const LARGO_PEDIDO: usize = 40 * 1024;
const LARGO_RESPUESTA: usize = 40 * 1024;
/// Dónde va la orden urgente, detrás del pedido.
const URGENTE: usize = LARGO_PEDIDO;
const PLAZO_US: u64 = 5_000_000;

const CABECERA_PEDIDO: usize = 40;
const CABECERA_RESPUESTA: usize = 16;

const MAYOR: u32 = 7;
const MENOR: u32 = 31;
/// `FUSE_BIG_WRITES`.
const ESCRITURAS_GRANDES: u32 = 1 << 5;

pub mod op {
    pub const BUSCAR: u32 = 1;
    pub const OLVIDAR: u32 = 2;
    pub const ATRIBUTOS: u32 = 3;
    pub const CAMBIAR: u32 = 4;
    pub const LEER_ENLACE: u32 = 5;
    pub const ENLACE_SIMBOLICO: u32 = 6;
    pub const NODO: u32 = 8;
    pub const DIRECTORIO: u32 = 9;
    pub const BORRAR: u32 = 10;
    pub const BORRAR_DIRECTORIO: u32 = 11;
    pub const RENOMBRAR: u32 = 12;
    pub const ENLAZAR: u32 = 13;
    pub const ABRIR: u32 = 14;
    pub const LEER: u32 = 15;
    pub const ESCRIBIR: u32 = 16;
    pub const VOLUMEN: u32 = 17;
    pub const SOLTAR: u32 = 18;
    pub const ASEGURAR: u32 = 20;
    pub const INICIAR: u32 = 26;
    pub const ABRIR_DIRECTORIO: u32 = 27;
    pub const LEER_DIRECTORIO: u32 = 28;
    pub const SOLTAR_DIRECTORIO: u32 = 29;
    pub const TERMINAR: u32 = 38;
}

/// El error de Linux que devuelve el otro lado, en los de aquí.
fn de_errno(n: i32) -> ErrorArchivos {
    match n {
        1 => ErrorArchivos::NoPermitido,
        2 => ErrorArchivos::NoExiste,
        13 => ErrorArchivos::SinPermiso,
        16 => ErrorArchivos::Ocupado,
        17 => ErrorArchivos::YaExiste,
        18 => ErrorArchivos::CruceDeVolumenes,
        20 => ErrorArchivos::NoEsDirectorio,
        21 => ErrorArchivos::EsDirectorio,
        22 => ErrorArchivos::ArgumentoInvalido,
        27 => ErrorArchivos::ArchivoGrande,
        28 => ErrorArchivos::SinEspacio,
        30 => ErrorArchivos::SoloLectura,
        31 => ErrorArchivos::DemasiadosEnlaces,
        36 => ErrorArchivos::NombreLargo,
        38 | 95 => ErrorArchivos::NoSoportado,
        39 => ErrorArchivos::DirectorioNoVacio,
        40 => ErrorArchivos::DemasiadosSimbolicos,
        116 => ErrorArchivos::NodoInvalido,
        122 => ErrorArchivos::CuotaExcedida { grupo: 0 },
        n => ErrorArchivos::Corrupto { texto: "error del anfitrión", numero: u64::from(n.unsigned_abs()) },
    }
}

pub fn sin_respuesta() -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto: "virtio-fs: el anfitrión no contesta", numero: 0 }
}

pub fn corta() -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto: "virtio-fs: respuesta cortada", numero: 0 }
}

pub struct Fuse {
    aparato: Box<dyn AparatoVirtio>,
    avisos: Avisos,
    dma: Dma,
    urgentes: Cola,
    pedidos: Cola,
    pedido: Coherente,
    respuesta: Coherente,
    etiqueta: String,
    ultimo: u64,
    menor: u32,
    escritura: usize,
    /// Cambia con cada sesión: los nodos de una anterior no valen en la nueva.
    pub epoca: u32,
    pedidos_hechos: u64,
    quieto: bool,
    perdido: bool,
}

fn poner_en_marcha(a: &dyn AparatoVirtio, dma: &Dma, avisos: &Avisos) -> Result<(Cola, Cola), Fallo> {
    let acordadas = negociar(a, 0, 0)?;
    let mut urgentes = Cola::crear(a, dma, COLA_URGENTE, acordadas, ENTRADAS)?;
    let mut pedidos = Cola::crear(a, dma, COLA_PEDIDOS, acordadas, ENTRADAS)?;
    urgentes.activar(a, avisos, AVISO_URGENTE)?;
    pedidos.activar(a, avisos, AVISO_PEDIDOS)?;
    // Las respuestas se esperan mirando: que no interrumpa.
    urgentes.callar();
    pedidos.callar();
    a.listo()?;
    Ok((urgentes, pedidos))
}

impl Fuse {
    pub fn abrir(aparato: Box<dyn AparatoVirtio>, avisos: Avisos) -> Result<Fuse, Fallo> {
        let mut etiqueta = [0u8; 36];
        aparato.leer_config(0, &mut etiqueta)?;
        let fin = etiqueta.iter().position(|&c| c == 0).unwrap_or(etiqueta.len());
        let etiqueta = String::from_utf8_lossy(etiqueta.get(..fin).unwrap_or_default()).into_owned();
        if config32(aparato.as_ref(), 36)? == 0 {
            return Err(Fallo::protocolo("virtio-fs sin colas de pedidos"));
        }
        let dma = aparato.dma()?;
        let (urgentes, pedidos) = poner_en_marcha(aparato.as_ref(), &dma, &avisos)?;
        let pedido = dma.coherente(LARGO_PEDIDO + 64)?;
        let respuesta = dma.coherente(LARGO_RESPUESTA)?;
        let mut fuse = Fuse {
            aparato,
            avisos,
            dma,
            urgentes,
            pedidos,
            pedido,
            respuesta,
            etiqueta,
            ultimo: 0,
            menor: 0,
            escritura: TROZO,
            epoca: 0,
            pedidos_hechos: 0,
            quieto: false,
            perdido: false,
        };
        fuse.empezar()?;
        Ok(fuse)
    }

    /// `FUSE_INIT`: acuerda la versión del protocolo.
    fn empezar(&mut self) -> Result<(), Fallo> {
        let mut pide = [0u8; 16];
        for (i, v) in [MAYOR, MENOR, TROZO as u32, ESCRITURAS_GRANDES].into_iter().enumerate() {
            if let Some(d) = pide.get_mut(i * 4..i * 4 + 4) {
                d.copy_from_slice(&v.to_le_bytes());
            }
        }
        // `flags2` y lo reservado van en cero.
        let resto = [0u8; 48];
        let r = self.pedir(op::INICIAR, 0, (0, 0), &[&pide, &resto]).map_err(|e| Fallo::protocolo(format!("virtio-fs: FUSE_INIT: {}", e)))?;
        let palabra = |en: usize| r.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let (Some(mayor), Some(menor), Some(escritura)) = (palabra(0), palabra(4), palabra(20)) else {
            return Err(Fallo::protocolo("virtio-fs: respuesta de FUSE_INIT cortada"));
        };
        if mayor != MAYOR || menor < 12 {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("el anfitrión habla FUSE {}.{}", mayor, menor)));
        }
        self.menor = menor.min(MENOR);
        self.escritura = (escritura as usize).clamp(4096, TROZO);
        Ok(())
    }

    pub fn etiqueta(&self) -> &str {
        &self.etiqueta
    }

    pub fn menor(&self) -> u32 {
        self.menor
    }

    /// Lo más que se escribe de una vez.
    pub fn escritura(&self) -> usize {
        self.escritura
    }

    pub fn perdido(&self) -> bool {
        self.perdido
    }

    pub fn describir(&self) -> String {
        format!(
            "virtio-fs «{}»: FUSE 7.{}, escrituras de {} bytes, {} pedidos{}\n",
            self.etiqueta,
            self.menor,
            self.escritura,
            self.pedidos_hechos,
            if self.perdido { ", sin contestar" } else { "" }
        )
    }

    pub fn confirmar(&mut self, numero: u32) {
        let cola = if numero == AVISO_URGENTE { COLA_URGENTE } else { COLA_PEDIDOS };
        // Si la línea es compartida, hay que volver a habilitarla.
        let _ = self.aparato.confirmar(cola);
    }

    fn cabecera(&mut self, largo: usize, operacion: u32, nodo: u64, quien: (u32, u32)) -> ([u8; CABECERA_PEDIDO], u64) {
        self.ultimo = self.ultimo.wrapping_add(1);
        let mut c = [0u8; CABECERA_PEDIDO];
        c[0..4].copy_from_slice(&(largo as u32).to_le_bytes());
        c[4..8].copy_from_slice(&operacion.to_le_bytes());
        c[8..16].copy_from_slice(&self.ultimo.to_le_bytes());
        c[16..24].copy_from_slice(&nodo.to_le_bytes());
        c[24..28].copy_from_slice(&quien.0.to_le_bytes());
        c[28..32].copy_from_slice(&quien.1.to_le_bytes());
        (c, self.ultimo)
    }

    /// Un pedido sobre `nodo`, hecho en nombre de `quien` (usuario y grupo);
    /// `partes` es lo que va detrás de la cabecera. Devuelve los datos de la
    /// respuesta.
    pub fn pedir(&mut self, operacion: u32, nodo: u64, quien: (u32, u32), partes: &[&[u8]]) -> Result<Vec<u8>, ErrorArchivos> {
        if self.perdido || self.quieto {
            return Err(sin_respuesta());
        }
        let largo = CABECERA_PEDIDO + partes.iter().map(|p| p.len()).sum::<usize>();
        if largo > LARGO_PEDIDO {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let (cabecera, unico) = self.cabecera(largo, operacion, nodo, quien);
        self.pedido.copiar_a(0, &cabecera);
        let mut en = CABECERA_PEDIDO;
        for p in partes {
            self.pedido.copiar_a(en, p);
            en += p.len();
        }
        let trozos = [
            Trozo { bus: self.pedido.bus(), largo: largo as u32, escribe: false },
            Trozo { bus: self.respuesta.bus(), largo: LARGO_RESPUESTA as u32, escribe: true },
        ];
        if self.pedidos.poner(&trozos, 0).is_err() {
            self.perdido = true;
            return Err(sin_respuesta());
        }
        self.pedidos.avisar_si_hace_falta(self.aparato.as_ref());
        let cola = &self.pedidos;
        if espera::exigir("un pedido de virtio-fs", PLAZO_US, || cola.hay_usados()).is_err() {
            self.perdido = true;
            return Err(sin_respuesta());
        }
        let Some(usado) = self.pedidos.usado() else {
            self.perdido = true;
            return Err(sin_respuesta());
        };
        self.pedidos_hechos += 1;
        let escrito = (usado.largo as usize).min(LARGO_RESPUESTA);
        if escrito < CABECERA_RESPUESTA {
            return Err(corta());
        }
        let mut c = [0u8; CABECERA_RESPUESTA];
        self.respuesta.copiar_de(0, &mut c);
        let (total, resto) = c.split_first_chunk::<4>().ok_or_else(corta)?;
        let (error, vuelta) = resto.split_first_chunk::<4>().ok_or_else(corta)?;
        if vuelta.first_chunk::<8>().map(|b| u64::from_le_bytes(*b)) != Some(unico) {
            self.perdido = true;
            return Err(corta());
        }
        let error = i32::from_le_bytes(*error);
        if error != 0 {
            return Err(de_errno(error.saturating_neg()));
        }
        let total = (u32::from_le_bytes(*total) as usize).clamp(CABECERA_RESPUESTA, escrito);
        let mut datos = Vec::new();
        datos.try_reserve_exact(total - CABECERA_RESPUESTA).map_err(|_| ErrorArchivos::SinMemoria)?;
        datos.resize(total - CABECERA_RESPUESTA, 0);
        if !datos.is_empty() {
            self.respuesta.copiar_de(CABECERA_RESPUESTA, &mut datos);
        }
        Ok(datos)
    }

    /// `FUSE_FORGET`: el nodo ya no se va a usar. No tiene respuesta y va por
    /// la cola urgente.
    pub fn olvidar(&mut self, nodo: u64, veces: u64) {
        if self.perdido || self.quieto {
            return;
        }
        let (cabecera, _) = self.cabecera(CABECERA_PEDIDO + 8, op::OLVIDAR, nodo, (0, 0));
        self.pedido.copiar_a(URGENTE, &cabecera);
        self.pedido.copiar_a(URGENTE + CABECERA_PEDIDO, &veces.to_le_bytes());
        let trozos = [Trozo { bus: self.pedido.bus() + URGENTE as u64, largo: CABECERA_PEDIDO as u32 + 8, escribe: false }];
        if self.urgentes.poner(&trozos, 0).is_err() {
            return;
        }
        self.urgentes.avisar_si_hace_falta(self.aparato.as_ref());
        let cola = &self.urgentes;
        if espera::exigir("el olvido de un nodo en virtio-fs", PLAZO_US, || cola.hay_usados()).is_err() {
            self.perdido = true;
            return;
        }
        self.urgentes.usado();
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.quieto = true;
        if let Err(f) = self.aparato.reiniciar() {
            notas.push(format!("virtio-fs: no se pudo detener: {}", f));
        }
        notas
    }

    pub fn reanudar(&mut self) -> Result<(), Fallo> {
        let (urgentes, pedidos) = poner_en_marcha(self.aparato.as_ref(), &self.dma, &self.avisos)?;
        (self.urgentes, self.pedidos) = (urgentes, pedidos);
        (self.quieto, self.perdido) = (false, false);
        self.epoca = self.epoca.wrapping_add(1);
        self.empezar()
    }
}

impl Drop for Fuse {
    fn drop(&mut self) {
        let _ = self.pedir(op::TERMINAR, 0, (0, 0), &[]);
        // Antes de soltar la memoria, el aparato deja de tocarla.
        let _ = self.aparato.reiniciar();
    }
}
