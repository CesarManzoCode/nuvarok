//! CTAPHID: paquetes de tamaño fijo con un canal, mensajes repartidos en uno de
//! inicio y sus continuaciones, KEEPALIVE mientras la llave trabaja o espera el
//! toque, y CANCEL.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use biblioteca as nv;
use comun_periferico::usb::{self, Entrada, Usb};
use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, tipo};
use controlador::familias::periferico::{InfoFido, LlaveFido};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

/// Llegó un paquete de la llave.
pub const LLEGO: u32 = 0;
/// La llave se fue.
pub const RETIRO: u32 = 1;

const DIFUSION: u32 = 0xffff_ffff;
const DE_INICIO: u8 = 0x80;

const PING: u8 = 0x01;
const MSG: u8 = 0x03;
const INIT: u8 = 0x06;
const CANCEL: u8 = 0x11;
const KEEPALIVE: u8 = 0x3b;
const ERROR: u8 = 0x3f;

const CAP_WINK: u8 = 0x01;
const CAP_CBOR: u8 = 0x04;
const CAP_SIN_MSG: u8 = 0x08;

const ERROR_OCUPADA: u8 = 0x06;

// Lo de HID.
const DESCRIPTOR_HID: u8 = 0x21;
const DESCRIPTOR_REPORTE: u8 = 0x22;
const GET_DESCRIPTOR: u8 = 0x06;
const SET_REPORT: u8 = 0x09;
const REPORTE_DE_SALIDA: u16 = 0x0200;

const ESCRITURA_MS: u32 = 1_000;
const INIT_MS: u64 = 1_000;

/// Lo que se saca del descriptor de reporte.
struct Forma {
    es_fido: bool,
    /// Bytes de los reportes de entrada y de salida; 0 si no se dicen.
    entrada: usize,
    salida: usize,
}

/// Recorre los elementos del descriptor buscando la colección de uso
/// `F1D0:0001` y el tamaño de sus reportes.
fn leer_forma(d: &[u8]) -> Forma {
    let mut f = Forma { es_fido: false, entrada: 0, salida: 0 };
    let (mut pagina, mut uso, mut bits, mut cuenta) = (0u32, None, 0u32, 0u32);
    let mut pos = 0usize;
    while let Some(&prefijo) = d.get(pos) {
        if prefijo == 0xfe {
            // Elemento largo: su tamaño va en el byte siguiente.
            pos = pos.saturating_add(3 + usize::from(d.get(pos + 1).copied().unwrap_or(0)));
            continue;
        }
        let largo = match prefijo & 3 {
            3 => 4,
            n => usize::from(n),
        };
        let Some(datos) = d.get(pos + 1..pos + 1 + largo) else { break };
        let valor = datos.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b));
        match ((prefijo >> 2) & 3, prefijo >> 4) {
            // Principales: entrada, salida y colección.
            (0, etiqueta) => {
                let bytes = (bits.saturating_mul(cuenta) / 8) as usize;
                match etiqueta {
                    0x8 => f.entrada = f.entrada.max(bytes),
                    0x9 => f.salida = f.salida.max(bytes),
                    0xa => f.es_fido |= pagina == 0xf1d0 && uso == Some(1),
                    _ => {}
                }
                uso = None;
            }
            // Globales.
            (1, 0x0) => pagina = valor,
            (1, 0x7) => bits = valor,
            (1, 0x9) => cuenta = valor,
            // Locales: el primer uso.
            (2, 0x0) => {
                uso.get_or_insert(valor);
            }
            _ => {}
        }
        pos += 1 + largo;
    }
    f
}

fn descriptor_de_reporte(aparato: &dyn AparatoUsb, i: &Interfaz) -> Result<Vec<u8>, Fallo> {
    // El descriptor HID dice cuánto mide el de reporte.
    let mut largo = 0usize;
    let mut extra = &i.extra[..];
    while let [l, clase, ..] = *extra {
        let Some(d) = extra.get(..usize::from(l)).filter(|d| d.len() >= 2) else { break };
        if clase == DESCRIPTOR_HID
            && let [_, _, _, _, _, _, DESCRIPTOR_REPORTE, a, b, ..] = *d
        {
            largo = usize::from(u16::from_le_bytes([a, b]));
        }
        extra = &extra[d.len()..];
    }
    let mut r = alloc::vec![0u8; if largo == 0 { 1024 } else { largo.min(4096) }];
    let pedido = Pedido {
        tipo: tipo::ESTANDAR | tipo::INTERFAZ,
        pedido: GET_DESCRIPTOR,
        valor: u16::from(DESCRIPTOR_REPORTE) << 8,
        indice: u16::from(i.numero),
    };
    let n = aparato.control_entrada(pedido, &mut r, ESCRITURA_MS).map_err(|f| f.en("el descriptor de reporte HID"))?;
    r.truncate(n);
    Ok(r)
}

#[derive(Clone, Copy, Default)]
struct Canal {
    /// 0 hasta que INIT asigne uno.
    cid: u32,
    protocolo: u8,
    version: (u8, u8, u8),
    capacidades: u8,
}

pub struct Llave {
    usb: Usb,
    avisos: Avisos,
    interfaz: u8,
    entrada: Entrada,
    /// Sin punto de salida los reportes van por `SET_REPORT`.
    salida: Option<u8>,
    tamano_entrada: usize,
    tamano_salida: usize,
    nombre: String,
    /// Una transacción a la vez.
    turno: Mutex<()>,
    canal: Mutex<Canal>,
    /// El canal para `cancelar`, sin esperar a nadie.
    cid: AtomicU32,
    estado_a: Mutex<Option<(Avisos, u32)>>,
    retirada: AtomicBool,
    contador: AtomicU32,
}

impl Llave {
    pub fn nueva(aparato: Box<dyn AparatoUsb>, avisos: Avisos, diario: &mut Diario) -> Result<Llave, Fallo> {
        let interfaz = usb::primera(&*aparato)?;
        let forma = leer_forma(&descriptor_de_reporte(&*aparato, &interfaz)?);
        if !forma.es_fido {
            return Err(Fallo::no_soportado("una interfaz HID sin el uso de FIDO (F1D0:0001)"));
        }
        let punto_entrada =
            *interfaz.punto(TipoPunto::Interrupcion, true).ok_or_else(|| Fallo::protocolo("la llave no tiene punto de entrada"))?;
        let punto_salida = interfaz.punto(TipoPunto::Interrupcion, false).copied();
        let tamano = |dicho: usize, del_punto: usize| if (16..=1024).contains(&dicho) { dicho } else { del_punto.clamp(16, 1024) };
        let tamano_entrada = tamano(forma.entrada, usize::from(punto_entrada.paquete_maximo));
        let tamano_salida = tamano(forma.salida, punto_salida.map_or(64, |p| usize::from(p.paquete_maximo)));
        let nombre = aparato.textos().1;
        aparato.avisar_retiro(&avisos, RETIRO)?;
        let llave = Llave {
            usb: Usb::nuevo(aparato),
            avisos,
            interfaz: interfaz.numero,
            entrada: Entrada::nueva(punto_entrada.direccion, tamano_entrada, LLEGO, 4),
            salida: punto_salida.map(|p| p.direccion),
            tamano_entrada,
            tamano_salida,
            nombre,
            turno: Mutex::new(()),
            canal: Mutex::new(Canal::default()),
            cid: AtomicU32::new(0),
            estado_a: Mutex::new(None),
            retirada: AtomicBool::new(false),
            contador: AtomicU32::new(0),
        };
        // Todavía nadie reparte avisos: el primer canal se pide leyendo directo.
        let canal = llave.pedir_canal(&mut |limite| llave.leer_directo(limite))?;
        llave.fijar(canal);
        diario.anotar(format!(
            "CTAPHID {}, capacidades {:#04x}, reportes de {} y {} bytes",
            canal.protocolo, canal.capacidades, tamano_entrada, tamano_salida
        ));
        llave.entrada.arrancar(&llave.usb, &llave.avisos)?;
        Ok(llave)
    }

    fn fijar(&self, c: Canal) {
        *self.canal.tomar() = c;
        self.cid.store(c.cid, Ordering::Release);
    }

    /// La próxima transacción pide un canal nuevo. El cerrojo se toma una sola
    /// vez: `fijar` lo vuelve a tomar y no puede ir con él puesto.
    fn olvidar_canal(&self) {
        self.canal.tomar().cid = 0;
        self.cid.store(0, Ordering::Release);
    }

    pub fn llego(&self, id: u64) {
        self.entrada.atender(&self.usb, &self.avisos, id, |_| {});
    }

    pub fn retirar(&self) {
        if !self.retirada.swap(true, Ordering::AcqRel) {
            self.entrada.parar(&self.usb);
        }
    }

    pub fn ausente(&self) -> bool {
        self.retirada.load(Ordering::Acquire) || self.usb.aparato().ausente()
    }

    pub fn suspender(&self) -> Vec<String> {
        self.entrada.parar(&self.usb);
        // Al volver se pide un canal nuevo.
        self.olvidar_canal();
        match self.usb.aparato().suspender(false) {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no se pudo suspender el puerto USB: {}", f)],
        }
    }

    pub fn reanudar(&self) -> Result<(), Fallo> {
        self.usb.aparato().reanudar()?;
        self.entrada.arrancar(&self.usb, &self.avisos)
    }

    fn leer_directo(&self, limite: Instante) -> Result<Vec<u8>, Fallo> {
        let falta = limite.duracion_desde(Instante::ahora()).como_ms().clamp(1, 1_000) as u32;
        let mut b = alloc::vec![0u8; self.tamano_entrada];
        let n = self.usb.aparato().leer(self.entrada.punto, &mut b, falta)?;
        b.truncate(n);
        Ok(b)
    }

    fn leer_encolado(&self, limite: Instante) -> Result<Vec<u8>, Fallo> {
        let falta = limite.duracion_desde(Instante::ahora()).como_ms().max(1);
        self.entrada
            .paquete(u32::try_from(falta).unwrap_or(u32::MAX))?
            .ok_or_else(|| Fallo::plazo("que la llave conteste"))
    }

    fn escribir_paquete(&self, p: &[u8]) -> Result<(), Fallo> {
        match self.salida {
            Some(punto) => self.usb.aparato().escribir(punto, p, ESCRITURA_MS),
            None => self.usb.control_salida(
                tipo::CLASE | tipo::INTERFAZ,
                SET_REPORT,
                REPORTE_DE_SALIDA,
                u16::from(self.interfaz),
                p,
            ),
        }
    }

    fn mensaje_maximo(&self) -> usize {
        (self.tamano_salida - 7 + 128 * (self.tamano_salida - 5)).min(u16::MAX as usize)
    }

    /// Manda un mensaje repartido en paquetes.
    fn mandar(&self, cid: u32, orden: u8, datos: &[u8]) -> Result<(), Fallo> {
        if datos.len() > self.mensaje_maximo() {
            return Err(Fallo::nuevo(Causa::Lleno, format!("un mensaje de {} bytes no cabe en CTAPHID", datos.len())));
        }
        let mut p = alloc::vec![0u8; self.tamano_salida];
        p[..4].copy_from_slice(&cid.to_be_bytes());
        p[4] = orden | DE_INICIO;
        p[5..7].copy_from_slice(&(datos.len() as u16).to_be_bytes());
        let primero = datos.len().min(self.tamano_salida - 7);
        p[7..7 + primero].copy_from_slice(&datos[..primero]);
        self.escribir_paquete(&p)?;
        for (secuencia, trozo) in datos[primero..].chunks(self.tamano_salida - 5).enumerate() {
            p.fill(0);
            p[..4].copy_from_slice(&cid.to_be_bytes());
            p[4] = secuencia as u8 & 0x7f;
            p[5..5 + trozo.len()].copy_from_slice(trozo);
            self.escribir_paquete(&p)?;
        }
        Ok(())
    }

    /// El mensaje siguiente del canal: `(orden, datos)`. Lo de otros canales se
    /// descarta.
    fn recibir(&self, cid: u32, limite: Instante, leer: &mut dyn FnMut(Instante) -> Result<Vec<u8>, Fallo>) -> Result<(u8, Vec<u8>), Fallo> {
        let mut en_curso: Option<(u8, usize, Vec<u8>, u8)> = None;
        loop {
            if limite.vencido() {
                return Err(Fallo::plazo("que la llave conteste"));
            }
            let p = leer(limite)?;
            let Some(&[a, b, c, d, cuarto]) = p.get(..5) else { continue };
            if u32::from_be_bytes([a, b, c, d]) != cid {
                continue;
            }
            if cuarto & DE_INICIO != 0 {
                let Some(&[alto, bajo]) = p.get(5..7) else { continue };
                let largo = usize::from(u16::from_be_bytes([alto, bajo]));
                let datos = p.get(7..).unwrap_or_default();
                en_curso = Some((cuarto & !DE_INICIO, largo, datos[..datos.len().min(largo)].to_vec(), 0));
            } else {
                // Una continuación suelta no dice nada.
                let Some((_, largo, datos, secuencia)) = en_curso.as_mut() else { continue };
                if cuarto != *secuencia {
                    return Err(Fallo::protocolo("la llave saltó un paquete"));
                }
                *secuencia += 1;
                let resto = p.get(5..).unwrap_or_default();
                datos.extend_from_slice(&resto[..resto.len().min(largo.saturating_sub(datos.len()))]);
            }
            if en_curso.as_ref().is_some_and(|(_, largo, datos, _)| datos.len() >= *largo) {
                if let Some((orden, _, datos, _)) = en_curso.take() {
                    return Ok((orden, datos));
                }
            }
        }
    }

    /// Pide un canal nuevo por el de difusión.
    fn pedir_canal(&self, leer: &mut dyn FnMut(Instante) -> Result<Vec<u8>, Fallo>) -> Result<Canal, Fallo> {
        let marca = (nv::tiempo::monotonico() as u64) ^ u64::from(self.contador.fetch_add(1, Ordering::Relaxed)) << 56;
        let marca = marca.to_le_bytes();
        self.mandar(DIFUSION, INIT, &marca)?;
        let limite = Instante::ahora() + Duracion::desde_ms(INIT_MS);
        loop {
            let (orden, r) = self.recibir(DIFUSION, limite, leer)?;
            // Puede llegar la respuesta a otro que pidió a la vez.
            if orden != INIT || r.get(..8) != Some(&marca[..]) {
                continue;
            }
            let Some(&[a, b, c, d, protocolo, mayor, menor, compilado, capacidades]) = r.get(8..17) else {
                return Err(Fallo::protocolo("la respuesta a INIT es corta"));
            };
            let cid = u32::from_be_bytes([a, b, c, d]);
            if cid == 0 || cid == DIFUSION {
                return Err(Fallo::protocolo("la llave dio un canal reservado"));
            }
            return Ok(Canal { cid, protocolo, version: (mayor, menor, compilado), capacidades });
        }
    }

    fn avisar(&self, estado: u8) {
        if let Some((avisos, numero)) = &*self.estado_a.tomar() {
            // Si nadie escucha, el intercambio sigue igual.
            let _ = avisos.avisar(*numero, [u64::from(estado), 0, 0, 0]);
        }
    }

    fn transaccion(&self, orden: u8, datos: &[u8], limite: Instante) -> Result<Vec<u8>, Fallo> {
        let mut leer = |l| self.leer_encolado(l);
        let mut cid = self.canal.tomar().cid;
        // Lo que quedó de una transacción abandonada.
        self.entrada.vaciar();
        if cid == 0 {
            let canal = self.pedir_canal(&mut leer)?;
            self.fijar(canal);
            cid = canal.cid;
        }
        loop {
            self.mandar(cid, orden, datos)?;
            loop {
                let (contesta, r) = match self.recibir(cid, limite, &mut leer) {
                    Ok(x) => x,
                    Err(f) => {
                        if f.causa == Causa::PlazoVencido {
                            let _ = self.cancelar();
                        }
                        return Err(f);
                    }
                };
                match contesta {
                    KEEPALIVE => self.avisar(r.first().copied().unwrap_or(0)),
                    ERROR => {
                        let e = r.first().copied().unwrap_or(0);
                        if e == ERROR_OCUPADA && !limite.vencido() {
                            controlador::espera::pausa_ms(50);
                            break;
                        }
                        // El canal se pide de nuevo la próxima vez.
                        self.olvidar_canal();
                        return Err(Fallo::nuevo(Causa::Rechazado, format!("la llave contestó el error CTAPHID {:#04x}", e)));
                    }
                    c if c == orden => return Ok(r),
                    otra => return Err(Fallo::protocolo(format!("la llave contestó la orden {:#04x} a la {:#04x}", otra, orden))),
                }
            }
        }
    }
}

impl LlaveFido for Llave {
    fn info(&self) -> InfoFido {
        let c = *self.canal.tomar();
        InfoFido {
            nombre: self.nombre.clone(),
            protocolo: c.protocolo,
            version: c.version,
            cbor: c.capacidades & CAP_CBOR != 0,
            msg: c.capacidades & CAP_SIN_MSG == 0,
            wink: c.capacidades & CAP_WINK != 0,
            mensaje_maximo: self.mensaje_maximo() as u16,
        }
    }

    fn intercambiar(&self, orden: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        // El canal y el control de la transacción son del controlador.
        if orden >= DE_INICIO || matches!(orden, INIT | CANCEL | KEEPALIVE | ERROR) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden CTAPHID {:#04x} no la manda un programa", orden)));
        }
        if self.retirada.load(Ordering::Acquire) {
            return Err(Fallo::ausente("la llave"));
        }
        let _turno = self.turno.tomar();
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms.max(100)));
        let r = self.transaccion(orden, datos, limite)?;
        if orden == PING && r != datos {
            return Err(Fallo::protocolo("el eco de la llave no coincide"));
        }
        if orden == MSG && r.len() < 2 {
            return Err(Fallo::protocolo("la respuesta U2F de la llave no trae estado"));
        }
        Ok(r)
    }

    fn cancelar(&self) -> Result<(), Fallo> {
        match self.cid.load(Ordering::Acquire) {
            0 => Ok(()),
            cid => self.mandar(cid, CANCEL, &[]),
        }
    }

    fn avisar_estado(&self, avisos: &Avisos, numero: u32) -> Result<(), Fallo> {
        *self.estado_a.tomar() = Some((avisos.duplicar()?, numero));
        Ok(())
    }
}
