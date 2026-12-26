//! Red entre dos equipos por el cable (USB4NET, antes ThunderboltIP).
//!
//! Cada lado le dice al otro por qué salto le va a mandar; cuando los dos lo
//! dijeron se abren los anillos y se hace el túnel. Una trama Ethernet se parte
//! en pedazos de hasta 4084 bytes, cada uno con su encabezado.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::thunderbolt::{Recepcion, TRAMA_DATOS_MAXIMA};
use controlador::{Causa, Fallo};

use crate::control::{Paquete, clase};
use crate::dominio::{Dominio, Novedad};
use crate::propiedades::{Directorio, Valor};
use crate::registros::SALTO_MINIMO;
use crate::segmentar;
use crate::topologia::ancho;
use crate::tuneles::dma::Cruce;
use crate::xdominio::{armar, en_ms, palabras_de, uuid_de};

/// Clase del directorio: c66189ca-1cce-4195-bdb8-49592e5f5a4f.
const SERVICIO: [u32; 4] = palabras_de([
    0xc6, 0x61, 0x89, 0xca, 0x1c, 0xce, 0x41, 0x95, 0xbd, 0xb8, 0x49, 0x59, 0x2e, 0x5f, 0x5a, 0x4f,
]);
/// Protocolo: 798f589e-3616-8a47-97c6-5664a920c8dd.
const PROTOCOLO: [u32; 4] = palabras_de([
    0x79, 0x8f, 0x58, 0x9e, 0x36, 0x16, 0x8a, 0x47, 0x97, 0xc6, 0x56, 0x64, 0xa9, 0x20, 0xc8, 0xdd,
]);

/// Lo que se anuncia: control de flujo de punta a punta, numerar los paquetes y
/// aceptarlos de 64 KiB.
const CON_FLUJO: u32 = 1 << 0;
const NUMERADAS: u32 = 1 << 1;
const DE_64K: u32 = 1 << 2;

mod que {
    pub const ENTRAR: u32 = 0;
    pub const ENTRAR_DA: u32 = 1;
    pub const SALIR: u32 = 2;
    pub const ESTADO: u32 = 3;
}

/// Palabras hasta el cuerpo: ruta, largo, protocolo, los dos identificadores,
/// el tipo y el número de orden.
const ENCABEZADO: usize = 17;
const VERSION: u32 = 1;
const ENTRAR_MS: u64 = 500;
const REPETIR_MS: u64 = 4500;
const PRIMERO_MS: u64 = 1000;
const SALIR_MS: u64 = 1000;
const INTENTOS_ENTRAR: u8 = 60;
/// Pocos: mientras se despide no se atiende nada más.
const INTENTOS_SALIR: u8 = 3;

const ANILLO: u32 = 256;
const COMIENZO: u8 = 1;
const FIN: u8 = 2;
const CABEZA_TRAMA: usize = 12;
const CARGA: usize = TRAMA_DATOS_MAXIMA - CABEZA_TRAMA;
const PEDAZOS_MAXIMOS: u32 = ANILLO / 4;
const PAQUETE_MAXIMO: usize = 64 << 10;

/// Contadores de la red con otro equipo.
#[derive(Clone, Copy, Debug, Default)]
pub struct CuentasRed {
    pub recibidas: u64,
    pub enviadas: u64,
    pub bytes_recibidos: u64,
    pub bytes_enviados: u64,
    /// Pedazos dañados, perdidos o que no encajan.
    pub rotas: u64,
    /// Tramas que no cabían en el anillo de envío.
    pub sin_lugar: u64,
}

#[derive(Default)]
struct Armando {
    total: u32,
    siguiente: u32,
    numero: u16,
    datos: Vec<u8>,
}

pub struct Red {
    pub mac: [u8; 6],
    pub conectada: bool,
    pub cuentas: CuentasRed,
    /// El otro aceptó que se entre, y pidió entrar.
    entramos: bool,
    entro: bool,
    salto_propio: u16,
    salto_suyo: u16,
    con_flujo: bool,
    orden: u32,
    intentos: u8,
    cuando: Option<i64>,
    espera: Option<(u32, i64)>,
    /// Anillos de envío y de recepción.
    anillos: Option<(u32, u32)>,
    numero: u16,
    armando: Armando,
    listas: VecDeque<Vec<u8>>,
}

impl Red {
    pub(crate) fn proximo(&self) -> Option<i64> {
        self.espera.map(|(_, c)| c).or(self.cuando)
    }

    fn olvidar(&mut self) {
        self.entramos = false;
        self.entro = false;
        self.espera = None;
        self.intentos = INTENTOS_ENTRAR;
        self.armando = Armando::default();
        self.listas.clear();
    }

    /// Agrega un pedazo recibido. Un paquete completo queda en `listas`.
    fn pedazo(&mut self, trama: &[u8]) -> bool {
        let Some((c, carga)) = trama.split_at_checked(CABEZA_TRAMA) else { return false };
        let largo = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as usize;
        let indice = u32::from(u16::from_le_bytes([c[4], c[5]]));
        let numero = u16::from_le_bytes([c[6], c[7]]);
        let total = u32::from_le_bytes([c[8], c[9], c[10], c[11]]);
        if largo == 0 || largo > carga.len() {
            return false;
        }
        let a = &mut self.armando;
        if a.siguiente == 0 {
            if indice != 0 || total == 0 || total > PEDAZOS_MAXIMOS {
                return false;
            }
            (a.total, a.numero) = (total, numero);
        } else if total != a.total || indice != a.siguiente || numero != a.numero || a.datos.len() + largo > PAQUETE_MAXIMO {
            return false;
        }
        a.datos.extend_from_slice(&carga[..largo]);
        a.siguiente += 1;
        if a.siguiente == a.total {
            let completo = core::mem::take(a).datos;
            self.cuentas.recibidas = self.cuentas.recibidas.wrapping_add(1);
            self.cuentas.bytes_recibidos = self.cuentas.bytes_recibidos.wrapping_add(completo.len() as u64);
            // El otro equipo no parte sus envíos TCP: cuenta con que se haga aquí.
            segmentar::partir(completo, &mut self.listas);
        }
        true
    }
}

/// Lo que este equipo anuncia para la red.
pub(crate) fn directorio() -> Directorio {
    let mut d = Directorio { clase: Some(SERVICIO), entradas: Vec::new() };
    d.poner("prtcid", Valor::Numero(1));
    d.poner("prtcvers", Valor::Numero(1));
    d.poner("prtcrevs", Valor::Numero(1));
    d.poner("prtcstns", Valor::Numero(CON_FLUJO | NUMERADAS | DE_64K));
    d
}

/// Una dirección local que siempre sale igual para el mismo equipo y puerto.
fn mac_de(uuid: &[u8; 16], puerto: u8) -> [u8; 6] {
    let suma = crate::crc::crc32c(uuid).to_le_bytes();
    let otra = crate::crc::crc8(uuid);
    // Local y de un solo destino, con el puerto físico en los bits altos.
    let fisico = puerto.saturating_sub(1) / 2;
    [fisico << 4 | 0x02, suma[0], suma[1], suma[2], suma[3], otra]
}

impl Dominio {
    /// Llegaron las propiedades del otro equipo: ¿habla red?
    pub(crate) fn red_revisar(&mut self, q: u32) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        let ofrece = x
            .propiedades
            .directorio("network")
            .filter(|d| d.numero("prtcid") == Some(1) && d.numero("prtcvers") == Some(1))
            .map(|d| d.numero("prtcstns").unwrap_or(0));
        match (ofrece, x.red.is_some()) {
            (Some(_), true) => {
                if let Some(r) = x.red.as_mut().filter(|r| !r.conectada && r.espera.is_none() && r.cuando.is_none()) {
                    r.intentos = INTENTOS_ENTRAR;
                    r.cuando = Some(en_ms(PRIMERO_MS));
                }
            }
            (Some(ajustes), false) if self.opciones.red => {
                let mac = mac_de(&x.propio, (x.ruta & 0x3F) as u8);
                x.red = Some(Red {
                    mac,
                    conectada: false,
                    cuentas: CuentasRed::default(),
                    entramos: false,
                    entro: false,
                    salto_propio: SALTO_MINIMO,
                    salto_suyo: 0,
                    con_flujo: self.info.control_de_flujo && ajustes & CON_FLUJO != 0,
                    orden: 0,
                    intentos: INTENTOS_ENTRAR,
                    cuando: Some(en_ms(PRIMERO_MS)),
                    espera: None,
                    anillos: None,
                    numero: 0,
                    armando: Armando::default(),
                    listas: VecDeque::new(),
                });
                let nombre = x.titulo();
                self.novedades.push_back(Novedad::RedAparece { equipo: q, mac, nombre });
            }
            (None, true) => self.red_quitar(q),
            _ => {}
        }
    }

    pub(crate) fn red_quitar(&mut self, q: u32) {
        self.red_bajar(q, true);
        if self.equipos.get_mut(&q).and_then(|x| x.red.take()).is_some() {
            self.novedades.push_back(Novedad::RedDesaparece { equipo: q });
        }
    }

    pub(crate) fn soltar_red_de_todos(&mut self) {
        for q in self.equipos.keys().copied().collect::<Vec<_>>() {
            self.red_bajar(q, true);
            if let Some(r) = self.equipos.get_mut(&q).and_then(|x| x.red.as_mut()) {
                r.cuando = None;
            }
        }
    }

    /// Corta la red. Con `avisar` se despide del otro, si sigue ahí.
    fn red_bajar(&mut self, q: u32, avisar: bool) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        let ido = x.ido;
        let Some(r) = &mut x.red else { return };
        let conectada = core::mem::take(&mut r.conectada);
        let entraron = r.entramos && r.entro;
        r.olvidar();
        r.cuando = Some(en_ms(PRIMERO_MS));
        let (anillos, cruce) = (r.anillos.take(), r.cruce());
        if avisar && entraron && !ido {
            self.red_despedir(q);
        }
        if let Some((envio, recepcion)) = anillos {
            self.control.nhi().cerrar_recepcion(recepcion);
            self.control.nhi().cerrar_envio(envio);
            self.red_cortar(q, cruce.con(envio, recepcion));
        }
        if conectada {
            self.novedades.push_back(Novedad::RedEnlace { equipo: q, mbits: 0 });
        }
    }

    /// Se espera la respuesta: los anillos no se pueden soltar mientras el otro
    /// siga mandando.
    fn red_despedir(&mut self, q: u32) {
        for _ in 0..INTENTOS_SALIR {
            let Some(ruta) = self.equipos.get(&q).map(|x| x.ruta) else { return };
            if self.red_mandar(q, 0, que::SALIR, None, &[]).is_err() {
                return;
            }
            let contesto = self.control.esperar(SALIR_MS, |p| {
                let suyo = p.ruta() == ruta && p.clase == clase::EQUIPO_RESPUESTA;
                let red = [p.palabra(3), p.palabra(4), p.palabra(5), p.palabra(6)] == PROTOCOLO;
                (suyo && red && p.palabra(15) == que::ESTADO).then_some(())
            });
            if contesto.is_some() || self.control.nhi().ausente() {
                return;
            }
        }
    }

    fn red_cortar(&mut self, q: u32, cruce: Cruce) {
        let Some(x) = self.equipos.get(&q) else { return };
        let (puerto, firmware) = (x.puerto, x.por_firmware.is_some());
        if firmware {
            let r = self.icm_cortar_equipo(q, cruce);
            return self.seguir("al cortar el paso a otro equipo", r);
        }
        self.dma_deshacer(puerto);
        let mut e = Some(puerto.e);
        while let Some(n) = e.filter(|n| !self.topo.ido(*n)) {
            self.encender_clx(n);
            e = self.topo.padre(n);
        }
    }

    pub(crate) fn red_avanzar(&mut self, q: u32) {
        let ahora = monotonico();
        let Some(r) = self.equipos.get_mut(&q).filter(|x| !x.ido).and_then(|x| x.red.as_mut()) else { return };
        if let Some((_, vence)) = r.espera {
            if vence > ahora {
                return;
            }
            r.espera = None;
            // Al otro lado quizá nadie abrió su red todavía.
            r.intentos = r.intentos.saturating_sub(1);
            r.cuando = (r.intentos > 0).then(|| en_ms(REPETIR_MS));
            if r.intentos == 0 {
                self.anotar("el otro equipo no contesta para hacer red; se sigue cuando él la pida");
            }
            return;
        }
        if r.cuando.is_none_or(|c| c > ahora) {
            return;
        }
        r.cuando = None;
        if r.entramos {
            return;
        }
        r.espera = Some((que::ENTRAR_DA, en_ms(ENTRAR_MS)));
        let (salto, intento) = (u32::from(r.salto_propio), u32::from(r.intentos));
        if let Err(f) = self.red_mandar(q, intento, que::ENTRAR, None, &[VERSION, salto, 0, 0, 0, 0]) {
            self.anotar(format!("no salió el pedido de red a otro equipo: {}", f));
        }
    }

    /// `orden` es el del pedido que se contesta; sin él, uno nuevo.
    fn red_mandar(&mut self, q: u32, secuencia: u32, tipo: u32, orden: Option<u32>, cuerpo: &[u32]) -> Result<(), Fallo> {
        let x = self.equipos.get_mut(&q).ok_or_else(|| Fallo::ausente("el otro equipo"))?;
        let uuid = x.uuid.ok_or_else(|| Fallo::protocolo("no se sabe quién es el otro equipo"))?;
        let r = x.red.as_mut().ok_or_else(|| Fallo::ausente("la red con el otro equipo"))?;
        let orden = orden.unwrap_or_else(|| {
            r.orden = r.orden.wrapping_add(1);
            r.orden
        });
        let propio = palabras_de(x.propio);
        let mut c = Vec::from(&propio[1..]);
        c.extend_from_slice(&palabras_de(uuid));
        c.push(tipo);
        c.push(orden);
        c.extend_from_slice(cuerpo);
        let p = armar(x.ruta, secuencia, &PROTOCOLO, propio[0], &c);
        // En este protocolo también los pedidos van con la clase de las respuestas.
        self.control.enviar(clase::EQUIPO_RESPUESTA, &p)
    }

    pub(crate) fn red_paquete(&mut self, q: u32, p: &Paquete, protocolo: &[u32; 4]) {
        if *protocolo != PROTOCOLO || p.palabras.len() < ENCABEZADO {
            return;
        }
        let Some(x) = self.equipos.get_mut(&q) else { return };
        if Some(uuid_de(p, 7)) != x.uuid || uuid_de(p, 11) != x.propio {
            return;
        }
        let Some(r) = &mut x.red else { return };
        let (secuencia, orden) = (p.palabra(2) >> 27 & 3, p.palabra(16));
        match p.palabra(15) {
            que::ENTRAR => {
                let salto = p.palabra(18);
                if r.conectada {
                    // Volvió a empezar sin despedirse.
                    self.red_bajar(q, false);
                }
                let Some(r) = self.equipos.get_mut(&q).and_then(|x| x.red.as_mut()) else { return };
                r.salto_suyo = u16::try_from(salto).unwrap_or(0);
                r.entro = true;
                if !r.entramos && r.espera.is_none() {
                    // Ya se sabe que está: no hay que esperar el próximo intento.
                    r.intentos = INTENTOS_ENTRAR;
                    r.cuando = Some(monotonico());
                }
                let m = r.mac;
                let mac = [u32::from_le_bytes([m[0], m[1], m[2], m[3]]), u32::from(m[4]) | u32::from(m[5]) << 8];
                let r = self.red_mandar(q, secuencia, que::ENTRAR_DA, Some(orden), &[0, mac[0], mac[1], 6, 0, 0, 0, 0]);
                match r {
                    Ok(()) => self.red_subir(q),
                    Err(f) => self.anotar(format!("no salió la respuesta de red a otro equipo: {}", f)),
                }
            }
            que::ENTRAR_DA if r.espera.is_some_and(|(t, _)| t == que::ENTRAR_DA) => {
                r.espera = None;
                if p.palabra(ENCABEZADO) != 0 {
                    r.cuando = Some(en_ms(REPETIR_MS));
                    return;
                }
                r.entramos = true;
                self.red_subir(q);
            }
            que::SALIR => {
                if let Err(f) = self.red_mandar(q, secuencia, que::ESTADO, None, &[0]) {
                    self.anotar(format!("no salió la despedida a otro equipo: {}", f));
                }
                self.red_bajar(q, false);
                // Solo vuelve si él lo pide.
                if let Some(r) = self.equipos.get_mut(&q).and_then(|x| x.red.as_mut()) {
                    r.cuando = None;
                }
            }
            _ => {}
        }
    }

    /// Con el permiso de los dos lados, abre los anillos y hace el túnel.
    fn red_subir(&mut self, q: u32) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        let Some(r) = x.red.as_mut().filter(|r| r.entramos && r.entro && !r.conectada) else { return };
        // Ya no hay nada que pedir.
        r.cuando = None;
        let (cruce, con_flujo) = (r.cruce(), r.con_flujo);
        let (salto_maximo, titulo) = (x.salto_maximo, x.titulo());
        let (velocidad, cuantos) = (u32::from(x.velocidad), if x.ancho & !ancho::UNO != 0 { 2 } else { 1 });
        match self.red_abrir(q, cruce, con_flujo, salto_maximo) {
            Ok(anillos) => {
                if let Some(r) = self.equipos.get_mut(&q).and_then(|x| x.red.as_mut()) {
                    r.anillos = Some(anillos);
                    r.conectada = true;
                }
                let mbits = match velocidad {
                    0 => 10_000,
                    v => v * cuantos * 1000,
                };
                self.anotar(format!("red en marcha con {}", titulo));
                self.novedades.push_back(Novedad::RedEnlace { equipo: q, mbits });
            }
            Err(f) => {
                self.avisar(format!("no se pudo hacer red con {}: {}", titulo, f));
                self.red_bajar(q, true);
                if let Some(r) = self.equipos.get_mut(&q).and_then(|x| x.red.as_mut()) {
                    r.cuando = None;
                }
            }
        }
    }

    fn red_abrir(&mut self, q: u32, cruce: Cruce, con_flujo: bool, salto_maximo: u16) -> Result<(u32, u32), Fallo> {
        if cruce.salto_recepcion < SALTO_MINIMO || cruce.salto_envio > salto_maximo {
            return Err(Fallo::protocolo(format!(
                "los saltos no valen: envía por {} (máximo {}) y recibe por {}",
                cruce.salto_envio, salto_maximo, cruce.salto_recepcion
            )));
        }
        let envio = self.control.nhi().abrir_envio(ANILLO, con_flujo)?;
        let como = Recepcion { entradas: ANILLO, comienzos: 1 << COMIENZO, finales: 1 << FIN, flujo_por: con_flujo.then_some(envio) };
        let recepcion = match self.control.nhi().abrir_recepcion(&como) {
            Ok(n) => n,
            Err(f) => {
                self.control.nhi().cerrar_envio(envio);
                return Err(f);
            }
        };
        if let Err(f) = self.red_tunel(q, cruce.con(envio, recepcion)) {
            self.control.nhi().cerrar_recepcion(recepcion);
            self.control.nhi().cerrar_envio(envio);
            return Err(f);
        }
        Ok((envio, recepcion))
    }

    fn red_tunel(&mut self, q: u32, cruce: Cruce) -> Result<(), Fallo> {
        let x = self.equipos.get(&q).ok_or_else(|| Fallo::ausente("el otro equipo"))?;
        let puerto = x.puerto;
        if x.por_firmware.is_some() {
            return self.icm_aprobar_equipo(q, cruce);
        }
        // Dormido, el enlace no despierta por lo que manda el otro equipo.
        self.apagar_clx_hasta_raiz(puerto.e);
        let t = self.dma_nuevo(puerto, cruce)?;
        self.guardar_y_encender(t).map(|_| ())
    }

    // --- Tramas ---

    /// Manda una trama Ethernet. `false` si no hay lugar ahora.
    pub fn red_enviar(&mut self, equipo: u32, trama: &[u8]) -> Result<bool, Fallo> {
        let r = self
            .equipos
            .get_mut(&equipo)
            .and_then(|x| x.red.as_mut())
            .ok_or_else(|| Fallo::ausente("la red con el otro equipo"))?;
        let Some((anillo, _)) = r.anillos.filter(|_| r.conectada) else {
            return Err(Fallo::ausente("el enlace de red con el otro equipo"));
        };
        let total = trama.len().div_ceil(CARGA);
        if total == 0 || total > PEDAZOS_MAXIMOS as usize {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una trama de {} bytes no se puede mandar", trama.len())));
        }
        let nhi = self.control.nhi();
        if nhi.lugar(anillo) < total {
            r.cuentas.sin_lugar = r.cuentas.sin_lugar.wrapping_add(1);
            return Ok(false);
        }
        let numero = r.numero;
        r.numero = numero.wrapping_add(1);
        for (n, carga) in trama.chunks(CARGA).enumerate() {
            let mut t = Vec::with_capacity(CABEZA_TRAMA + carga.len());
            t.extend_from_slice(&(carga.len() as u32).to_le_bytes());
            t.extend_from_slice(&(n as u16).to_le_bytes());
            t.extend_from_slice(&numero.to_le_bytes());
            t.extend_from_slice(&(total as u32).to_le_bytes());
            t.extend_from_slice(carga);
            nhi.enviar(anillo, COMIENZO, FIN, &t)?;
        }
        r.cuentas.enviadas = r.cuentas.enviadas.wrapping_add(1);
        r.cuentas.bytes_enviados = r.cuentas.bytes_enviados.wrapping_add(trama.len() as u64);
        Ok(true)
    }

    /// La siguiente trama Ethernet que llegó del otro equipo.
    pub fn red_recibir(&mut self, equipo: u32) -> Option<Vec<u8>> {
        let r = self.equipos.get_mut(&equipo)?.red.as_mut()?;
        let (_, anillo) = r.anillos?;
        let mut trama = Vec::new();
        while r.listas.is_empty() {
            trama.clear();
            let marca = self.control.nhi().recibir(anillo, &mut trama)?;
            if marca.error_crc || marca.desborde || !r.pedazo(&trama) {
                r.cuentas.rotas = r.cuentas.rotas.wrapping_add(1);
                r.armando = Armando::default();
            }
        }
        r.listas.pop_front()
    }

    /// Los equipos con red en marcha.
    pub fn redes(&self) -> Vec<u32> {
        self.equipos.iter().filter(|(_, x)| x.red.as_ref().is_some_and(|r| r.conectada)).map(|(q, _)| *q).collect()
    }
}

impl Red {
    fn cruce(&self) -> Cruce {
        Cruce { salto_envio: self.salto_propio, anillo_envio: 0, salto_recepcion: self.salto_suyo, anillo_recepcion: 0 }
    }
}

impl Cruce {
    fn con(self, envio: u32, recepcion: u32) -> Cruce {
        Cruce { anillo_envio: envio as u16, anillo_recepcion: recepcion as u16, ..self }
    }
}
