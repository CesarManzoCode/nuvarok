//! El chip por USB. Si arranca con su cargador de fábrica se le sube el
//! firmware (un TRX) por él; después las órdenes van por el canal de control y
//! las tramas y avisos por los puntos bulk, todo con la cabecera BCDC.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia};
use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::eventos;
use crate::firmware::{self, Archivos};
use crate::transporte::{Recogido, Transporte};
use crate::wl;

pub const AVISO_LECTURA: u32 = 1;
const AVISO_ENVIADA: u32 = 2;
const AVISO_RETIRO: u32 = 3;

// Pedidos al cargador (fabricante, a la interfaz).
const ESTADO: u8 = 0;
const CORRER: u8 = 2;
const EMPEZAR: u8 = 3;
const VERSION: u8 = 5;
const REPONER_CONFIGURACION: u8 = 8;
/// El «chip» que contesta un aparato que ya corre su firmware.
const YA_ARRANCADO: u32 = 0xA123;
// Estados de la carga.
const ESPERANDO: u32 = 0;
const CABECERA_MALA: u32 = 2;
const SUMA_MALA: u32 = 3;
const LISTO_PARA_CORRER: u32 = 4;
const MARCA_TRX: u32 = 0x3052_4448;
const TRX_SIN_COMPRIMIR: u32 = 0x20;
const TROZO: usize = 1500;

const LECTURAS: usize = 8;
const LARGO_LECTURA: usize = 2048;
const MAX_ENVIOS: usize = 48;
const MAX_ORDEN: usize = 1518;
const PLAZO_MS: u32 = 2_000;

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    firmware: Archivos,
    interfaz: u8,
    entrada: u8,
    salida: u8,
    base: Option<&'static str>,
    /// Lecturas encoladas.
    lecturas: Vec<u64>,
    /// Envíos encolados y su marca.
    envios: Vec<(u64, u32)>,
    pedido: u16,
    chip: (u32, u32),
    suspendido: bool,
}

impl Usb {
    pub fn nuevo(
        aparato: Box<dyn AparatoUsb>,
        avisos: Avisos,
        firmware: Archivos,
        diario: &mut Diario,
    ) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let primera = interfaces.first().ok_or_else(|| Fallo::protocolo("el aparato no tiene interfaces"))?;
        let punto = |entrada| primera.punto(TipoPunto::Bulk, entrada).map(|p| p.direccion);
        let (Some(entrada), Some(salida)) = (punto(true), punto(false)) else {
            return Err(Fallo::protocolo("le faltan los puntos bulk"));
        };
        let interfaz = primera.numero;
        let mut u = Usb {
            aparato,
            avisos,
            firmware,
            interfaz,
            entrada,
            salida,
            base: None,
            lecturas: Vec::new(),
            envios: Vec::new(),
            pedido: 0,
            chip: (0, 0),
            suspendido: false,
        };
        u.arrancar(diario)?;
        u.aparato.avisar_retiro(&u.avisos, AVISO_RETIRO)?;
        u.leer_mas()?;
        Ok(u)
    }

    /// Un pedido al cargador de fábrica.
    fn cargador(&self, pedido: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        let p = Pedido { tipo: 0x40 | 0x01, pedido, valor: 0, indice: 0 };
        self.aparato.control_entrada(p, destino, PLAZO_MS)
    }

    fn version_del_cargador(&self) -> Result<(u32, u32), Fallo> {
        let mut r = [0u8; 24];
        self.cargador(VERSION, &mut r)?;
        Ok((wl::le32(&r, 0).unwrap_or(0), wl::le32(&r, 4).unwrap_or(0)))
    }

    fn estado_de_carga(&self, pedido: u8) -> Result<(u32, usize), Fallo> {
        let mut r = [0u8; 8];
        self.cargador(pedido, &mut r)?;
        Ok((wl::le32(&r, 0).unwrap_or(u32::MAX), wl::le32(&r, 4).unwrap_or(0) as usize))
    }

    /// Sube el firmware si el aparato sigue en su cargador.
    fn arrancar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let (chip, rev) = self.version_del_cargador().map_err(|f| f.en("preguntar al cargador"))?;
        if chip == YA_ARRANCADO {
            diario.anotar("el firmware ya estaba corriendo");
            let mut r = [0u8; 24];
            self.cargador(REPONER_CONFIGURACION, &mut r)?;
            return Ok(());
        }
        let base = firmware::base(firmware::USB, chip, rev)?;
        self.base = Some(base);
        self.chip = (chip, rev);
        diario.anotar(format!("chip {chip} rev {rev}, firmware {base}"));
        let imagen = firmware::leer(&self.firmware, base, ".bin")?;
        let largo = self.largo_trx(&imagen)?;
        self.subir(imagen.get(..largo).unwrap_or(&imagen))?;
        let (estado, _) = self.estado_de_carga(ESTADO)?;
        if estado != LISTO_PARA_CORRER {
            return Err(Fallo::protocolo(format!("el cargador no quedó listo para correr: estado {estado}")));
        }
        self.estado_de_carga(CORRER)?;
        let mut respuesta = Ok(());
        let corre = espera::hasta(1_500_000, || match self.version_del_cargador() {
            Ok((c, _)) => c == YA_ARRANCADO,
            Err(f) if f.causa == Causa::PlazoVencido => false,
            Err(f) => {
                respuesta = Err(f);
                true
            }
        });
        respuesta.map_err(|f| f.en("el aparato se volvió a enumerar al arrancar el firmware"))?;
        if !corre {
            return Err(Fallo::plazo("el firmware en arrancar"));
        }
        let mut r = [0u8; 24];
        self.cargador(REPONER_CONFIGURACION, &mut r)?;
        Ok(())
    }

    /// Lo que mide la imagen TRX según su cabecera.
    fn largo_trx(&self, imagen: &[u8]) -> Result<usize, Fallo> {
        let campos = (wl::le32(imagen, 0), wl::le32(imagen, 12), wl::le32(imagen, 16));
        let (Some(MARCA_TRX), Some(marcas), Some(largo)) = campos else {
            return Err(Fallo::protocolo("el firmware no es un archivo TRX"));
        };
        if marcas & TRX_SIN_COMPRIMIR == 0 {
            return Err(Fallo::no_soportado("un firmware TRX comprimido"));
        }
        Ok((largo as usize).saturating_add(28).min(imagen.len()))
    }

    fn subir(&mut self, imagen: &[u8]) -> Result<(), Fallo> {
        let (mut estado, mut recibidos) = self.estado_de_carga(EMPEZAR)?;
        if estado != ESPERANDO {
            return Err(Fallo::protocolo(format!("el cargador no está esperando: estado {estado}")));
        }
        let mut enviados = 0;
        let mut sin_avanzar = 0;
        while recibidos != imagen.len() {
            if recibidos == enviados {
                let mut largo = (imagen.len() - enviados).min(TROZO);
                // Un múltiplo de 64 pediría un paquete vacío detrás.
                if largo % 64 == 0 && largo > 4 {
                    largo -= 4;
                }
                let trozo = imagen.get(enviados..enviados + largo).unwrap_or(&[]);
                self.aparato.escribir(self.salida, trozo, PLAZO_MS)?;
                enviados += largo;
                sin_avanzar = 0;
            } else {
                sin_avanzar += 1;
                if sin_avanzar > 200 {
                    return Err(Fallo::plazo("el cargador en recibir un trozo"));
                }
                espera::pausa_ms(1);
            }
            (estado, recibidos) = self.estado_de_carga(ESTADO)?;
            if estado == CABECERA_MALA || estado == SUMA_MALA {
                return Err(Fallo::protocolo(format!("el cargador rechazó el firmware: estado {estado}")));
            }
        }
        Ok(())
    }

    fn leer_mas(&mut self) -> Result<(), Fallo> {
        while self.lecturas.len() < LECTURAS {
            let id = self.aparato.encolar(self.entrada, Transferencia::Leer(LARGO_LECTURA), &self.avisos, AVISO_LECTURA)?;
            self.lecturas.push(id);
        }
        Ok(())
    }

    /// Una trama que llegó por el bulk: se le quita la cabecera BCDC.
    fn repartir(d: &[u8], salida: &mut Recogido) {
        let Some(&[marcas, _, interfaz, desplazamiento]) = d.get(..4) else { return };
        // Versión 2 del protocolo.
        if marcas >> 4 != 2 {
            return;
        }
        let Some(trama) = d.get(4 + usize::from(desplazamiento) * 4..) else { return };
        if trama.len() < 14 {
            return;
        }
        if eventos::es_aviso(trama) {
            salida.avisos.push(trama.to_vec());
        } else {
            salida.tramas.push((interfaz & 0x0F, trama.to_vec()));
        }
    }

    fn terminada_de_lectura(&mut self, id: u64, salida: &mut Recogido) {
        let Some(n) = self.lecturas.iter().position(|&x| x == id) else { return };
        match self.aparato.recoger(id) {
            Ok(t) => Self::repartir(t.datos.get(..t.largo).unwrap_or(&[]), salida),
            Err(f) if f.causa == Causa::Lleno => return,
            Err(f) => {
                if f.causa != Causa::Ausente && f.causa != Causa::Suspendido {
                    salida.notas.push(f.en("leer del chip").texto);
                    if let Err(f) = self.aparato.despejar(self.entrada) {
                        salida.notas.push(f.texto);
                    }
                }
            }
        }
        self.lecturas.swap_remove(n);
        if !self.suspendido
            && !self.aparato.ausente()
            && let Err(f) = self.leer_mas()
        {
            salida.notas.push(f.texto);
        }
    }

    fn terminada_de_envio(&mut self, id: u64, salida: &mut Recogido) {
        let Some(n) = self.envios.iter().position(|x| x.0 == id) else { return };
        let bien = match self.aparato.recoger(id) {
            Ok(_) => true,
            Err(f) if f.causa == Causa::Lleno => return,
            Err(_) => false,
        };
        let (_, marca) = self.envios.swap_remove(n);
        salida.enviadas.push((marca, bien));
        salida.hay_lugar = true;
    }
}

impl Transporte for Usb {
    fn orden(&mut self, interfaz: u8, orden: u32, escribir: bool, datos: &[u8], respuesta: usize) -> Result<Vec<u8>, Fallo> {
        if datos.len() + 16 > MAX_ORDEN {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden {orden} no cabe: {} bytes", datos.len())));
        }
        let largo = datos.len().max(respuesta).min(MAX_ORDEN - 16);
        self.pedido = self.pedido.wrapping_add(1).max(1);
        let marcas = u32::from(self.pedido) << 16 | u32::from(interfaz & 0x0F) << 12 | if escribir { 0x02 } else { 0 };
        let mut m = Vec::with_capacity(16 + largo);
        m.extend_from_slice(&orden.to_le_bytes());
        m.extend_from_slice(&(largo as u32).to_le_bytes());
        m.extend_from_slice(&marcas.to_le_bytes());
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(datos);
        m.resize(16 + largo, 0);
        let indice = u16::from(self.interfaz);
        self.aparato.control_salida(Pedido { tipo: 0x21, pedido: 0, valor: 0, indice }, &m, PLAZO_MS)?;
        let mut r = vec![0u8; 16 + largo];
        // Puede quedar una respuesta vieja por delante.
        for _ in 0..5 {
            let n = self.aparato.control_entrada(Pedido { tipo: 0x21, pedido: 1, valor: 0, indice }, &mut r, PLAZO_MS)?;
            let (Some(flags), Some(estado)) = (wl::le32(&r, 8), wl::le32(&r, 12)) else { continue };
            if n < 16 || flags >> 16 != u32::from(self.pedido) {
                continue;
            }
            if flags & 0x01 != 0 {
                return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware rechazó la orden {orden}: error {}", estado as i32)));
            }
            let hay = (n - 16).min(respuesta);
            return Ok(r.get(16..16 + hay).unwrap_or(&[]).to_vec());
        }
        Err(Fallo::plazo(&format!("la respuesta a la orden {orden}")))
    }

    fn transmitir(&mut self, interfaz: u8, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx> {
        if self.aparato.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if self.envios.len() >= MAX_ENVIOS {
            return Err(ErrorTx::ColaLlena);
        }
        let mut d = Vec::with_capacity(4 + trama.len());
        d.extend_from_slice(&[0x20, prioridad & 7, interfaz & 0x0F, 0]);
        d.extend_from_slice(trama);
        let id = self
            .aparato
            .encolar(self.salida, Transferencia::Escribir(d, true), &self.avisos, AVISO_ENVIADA)
            .map_err(|_| ErrorTx::ColaLlena)?;
        self.envios.push((id, marca));
        Ok(())
    }

    fn atender(&mut self, numero: u32, id: u64, salida: &mut Recogido) {
        match numero {
            AVISO_LECTURA => self.terminada_de_lectura(id, salida),
            AVISO_ENVIADA => self.terminada_de_envio(id, salida),
            _ => {}
        }
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        if !self.suspendido
            && !self.aparato.ausente()
            && let Err(f) = self.leer_mas()
        {
            salida.notas.push(f.texto);
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        if self.suspendido || self.aparato.ausente() {
            return;
        }
        for id in self.lecturas.clone() {
            self.terminada_de_lectura(id, salida);
        }
        self.revisar(salida);
    }

    fn modo_punto(&mut self, _interfaz: u8, _si: bool) {}

    fn soltar_destinos(&mut self, _interfaz: Option<u8>) {}

    fn clm(&mut self) -> Option<(String, Vec<u8>)> {
        firmware::si_esta(&self.firmware, self.base?, ".clm_blob")
    }

    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let _ = self.aparato.cancelar(self.entrada);
        let _ = self.aparato.cancelar(self.salida);
        self.lecturas.clear();
        self.envios.clear();
        self.aparato.reiniciar().map_err(|f| f.en("reiniciar el puerto"))?;
        self.arrancar(diario)?;
        self.leer_mas()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.suspendido = true;
        for punto in [self.entrada, self.salida] {
            if let Err(f) = self.aparato.cancelar(punto) {
                notas.push(f.texto);
            }
        }
        if let Err(f) = self.aparato.suspender(false) {
            notas.push(f.en("suspender el puerto").texto);
        }
        notas
    }

    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo> {
        self.aparato.reanudar()?;
        self.suspendido = false;
        // Si contesta la orden de versión, el firmware sigue ahí.
        if self.orden(0, wl::VERSION, false, &[0; 4], 4).is_ok() {
            self.leer_mas()?;
            return Ok(false);
        }
        self.reiniciar(diario)?;
        Ok(true)
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!(
            "Broadcom USB {:04x}:{:04x} en {}{}, {} envíos en vuelo",
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.aparato.ruta(),
            if self.chip.0 != 0 { format!(", chip {} rev {}", self.chip.0, self.chip.1) } else { "".to_string() },
            self.envios.len(),
        )
    }
}
