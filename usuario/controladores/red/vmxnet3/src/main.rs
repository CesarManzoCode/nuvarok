//! La red vmxnet3 de VMware (`15ad:07b0`), con una cola de envío y una de
//! recepción. Datos del aparato: los encabezados del controlador de FreeBSD y su
//! secuencia de arranque (I-084).

#![no_std]
#![no_main]

extern crate alloc;

mod anillos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Filtro, Novedades, Reanudacion, Red, Suma, Trama,
    velocidades,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};

use anillos::{Ayudas, Envios, OM_SUMA, OM_TSO, Recepcion, TX};

controlador::modulo! {
    nombre: "ctl-red-vmxnet3",
    familia: Red,
    reglas: &[Regla::pci(0x15ad, 0x07b0)],
    firmware: &[],
    iniciar: iniciar,
}

/// BAR 0.
const IMASK: usize = 0x000;
const TXPROD: usize = 0x600;
const RXPROD1: usize = 0x800;
const RXPROD2: usize = 0xA00;
/// BAR 1.
const VRRS: usize = 0x000;
const UVRS: usize = 0x008;
const DSL: usize = 0x010;
const DSH: usize = 0x018;
const CMD: usize = 0x020;
const MACL: usize = 0x028;
const MACH: usize = 0x030;
const ICR: usize = 0x038;
const ECR: usize = 0x040;

const CMD_HABILITAR: u32 = 0xCAFE_0000;
const CMD_DESHABILITAR: u32 = 0xCAFE_0001;
const CMD_REINICIAR: u32 = 0xCAFE_0002;
const CMD_MODO_RX: u32 = 0xCAFE_0003;
const CMD_FILTRO: u32 = 0xCAFE_0004;
const CMD_FILTRO_VLAN: u32 = 0xCAFE_0005;
const CMD_ESTADO_COLAS: u32 = 0xF00D_0000;
const CMD_ESTADISTICAS: u32 = 0xF00D_0001;
const CMD_ENLACE: u32 = 0xF00D_0002;
const CMD_MACL: u32 = 0xF00D_0003;
const CMD_MACH: u32 = 0xF00D_0004;
const CMD_INTERRUPCIONES: u32 = 0xF00D_0008;

/// `vmxnet3_driver_shared`.
const DS_MAGIA: usize = 0;
const DS_VERSION: usize = 8;
const DS_HUESPED: usize = 12;
const DS_REVISION: usize = 16;
const DS_UPT: usize = 20;
const DS_RASGOS: usize = 24;
const DS_COLAS: usize = 40;
const DS_COLAS_LARGO: usize = 52;
const DS_MTU: usize = 56;
const DS_SG_RX: usize = 60;
const DS_COLAS_TX: usize = 62;
const DS_COLAS_RX: usize = 63;
const DS_AUTOMASK: usize = 80;
const DS_INTERRUPCIONES: usize = 81;
const DS_DE_SUCESOS: usize = 82;
const DS_MODERACION: usize = 83;
const DS_ICTRL: usize = 108;
const DS_MODO_RX: usize = 120;
const DS_MCAST_LARGO: usize = 124;
const DS_MCAST: usize = 128;
const DS_VLAN: usize = 136;
const DS_SUCESOS: usize = 696;
const MAGIA: u32 = 0xBABE_FEE1;
const VERSION_DEL_CONTROLADOR: u32 = 0x0001_0000;
/// Sistema desconocido, de 64 bits.
const HUESPED: u32 = 0x02;
const MODERACION_ADAPTATIVA: u8 = 8;
const ICTRL_APAGADAS: u32 = 1;

/// `vmxnet3_txq_shared` y `vmxnet3_rxq_shared`, seguidas, de 256 bytes cada una.
const TXQ: usize = 0;
const RXQ: usize = 256;
const COLAS_LARGO: usize = 512;

const RX_UNICAST: u32 = 0x01;
const RX_MULTICAST: u32 = 0x02;
const RX_DIFUSION: u32 = 0x04;
const RX_TODOS_LOS_GRUPOS: u32 = 0x08;
const RX_PROMISCUO: u32 = 0x10;
const MAX_GRUPOS: usize = 32;

const SUCESO_ERROR_RX: u32 = 0x01;
const SUCESO_ERROR_TX: u32 = 0x02;
const SUCESO_ENLACE: u32 = 0x04;

const UPT_SUMA: u64 = 0x01;
const UPT_VLAN: u64 = 0x04;

const MTU_MINIMO: u16 = 60;
const MTU_MAXIMO: u16 = 9000;
const PRESUPUESTO: usize = 256;
const TRAMA_MAXIMA: usize = 65_549;

#[derive(Default)]
struct Cuenta {
    rx_tramas: u64,
    rx_bytes: u64,
    rx_errores: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
    reinicios: u64,
}

struct Armado {
    datos: Vec<u8>,
    error: bool,
    vlan: Option<u16>,
    suma_bien: bool,
}

struct Modulo {
    aparato: Aparato,
    bar0: Registros,
    bar1: Registros,
    ds: Coherente,
    colas: Coherente,
    grupos: Coherente,
    envios: Envios,
    recepcion: Recepcion,
    vectores: Vectores,
    avisos: Avisos,
    mac: [u8; 6],
    mtu: u16,
    modo_rx: u32,
    grupos_puestos: u16,
    vlan: Option<Vec<u16>>,
    enlace: EstadoEnlace,
    parcial: Option<Armado>,
    suspendido: bool,
    ausente: bool,
    cuenta: Cuenta,
    diario: Diario,
}

impl Modulo {
    fn orden(&self, orden: u32) {
        self.bar1.escribir32(CMD, orden);
    }

    fn preguntar(&self, orden: u32) -> u32 {
        self.orden(orden);
        self.bar1.leer32(CMD)
    }

    fn detener(&self) {
        self.orden(CMD_DESHABILITAR);
        self.orden(CMD_REINICIAR);
    }

    fn varios_vectores(&self) -> bool {
        self.vectores.cantidad() >= 2
    }

    fn poner_mac(&self) {
        let m = self.mac;
        self.bar1.escribir32(MACL, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.bar1.escribir32(MACH, u32::from(u16::from_le_bytes([m[4], m[5]])));
    }

    /// Escribe la memoria compartida entera y habilita el aparato.
    fn armar(&mut self) -> Result<(), Fallo> {
        self.detener();
        self.envios.reiniciar();
        self.recepcion.reiniciar();
        self.parcial = None;
        self.ds.poner_cero(0, self.ds.largo());
        self.colas.poner_cero(0, COLAS_LARGO);
        let (evento, del_envio, cuantas) = if self.varios_vectores() { (1u8, 2u8, 3u8) } else { (0, 1, 2) };

        let c = &self.colas;
        c.escribir(TXQ + 16, self.envios.descriptores.bus());
        c.escribir(TXQ + 32, self.envios.completados.bus());
        c.escribir(TXQ + 56, TX as u32);
        c.escribir(TXQ + 64, TX as u32);
        c.escribir(TXQ + 72, del_envio);
        c.escribir(RXQ + 16, self.recepcion.ordenes[0].descriptores.bus());
        c.escribir(RXQ + 24, self.recepcion.ordenes[1].descriptores.bus());
        c.escribir(RXQ + 32, self.recepcion.completados.bus());
        c.escribir(RXQ + 56, anillos::RX as u32);
        c.escribir(RXQ + 60, anillos::RX as u32);
        c.escribir(RXQ + 64, 2 * anillos::RX as u32);
        c.escribir(RXQ + 72, 0u8);

        let automascara = (self.preguntar(CMD_INTERRUPCIONES) >> 2) & 3 == 0;
        let ds = &self.ds;
        ds.escribir(DS_MAGIA, MAGIA);
        ds.escribir(DS_VERSION, VERSION_DEL_CONTROLADOR);
        ds.escribir(DS_HUESPED, HUESPED);
        ds.escribir(DS_REVISION, 1u32);
        ds.escribir(DS_UPT, 1u32);
        ds.escribir(DS_RASGOS, UPT_SUMA | if self.vlan.is_some() { UPT_VLAN } else { 0 });
        ds.escribir(DS_COLAS, c.bus());
        ds.escribir(DS_COLAS_LARGO, COLAS_LARGO as u32);
        ds.escribir(DS_MTU, u32::from(self.mtu));
        ds.escribir(DS_SG_RX, 8u16);
        ds.escribir(DS_COLAS_TX, 1u8);
        ds.escribir(DS_COLAS_RX, 1u8);
        ds.escribir(DS_AUTOMASK, u8::from(automascara));
        ds.escribir(DS_INTERRUPCIONES, cuantas);
        ds.escribir(DS_DE_SUCESOS, evento);
        for i in 0..usize::from(cuantas) {
            ds.escribir(DS_MODERACION + i, MODERACION_ADAPTATIVA);
        }
        ds.escribir(DS_ICTRL, ICTRL_APAGADAS);
        ds.escribir(DS_MCAST, self.grupos.bus());
        self.escribir_filtros();

        self.poner_mac();
        self.bar1.escribir32(DSL, self.ds.bus() as u32);
        self.bar1.escribir32(DSH, (self.ds.bus() >> 32) as u32);
        let r = self.preguntar(CMD_HABILITAR);
        if r != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("vmxnet3 no se habilitó: {:#x}", r)));
        }
        self.bar0.escribir32(RXPROD1, self.recepcion.ordenes[0].llenar as u32);
        self.bar0.escribir32(RXPROD2, self.recepcion.ordenes[1].llenar as u32);
        self.orden(CMD_FILTRO);
        self.orden(CMD_MODO_RX);
        self.orden(CMD_FILTRO_VLAN);
        self.ds.escribir(DS_ICTRL, 0u32);
        for i in 0..self.vectores.cantidad().min(2) {
            self.bar0.escribir32(IMASK + 8 * i as usize, 0);
        }
        Ok(())
    }

    /// El modo de recepción, la cantidad de grupos y la tabla de VLAN.
    fn escribir_filtros(&self) {
        self.ds.escribir(DS_MODO_RX, self.modo_rx);
        self.ds.escribir(DS_MCAST_LARGO, self.grupos_puestos * 6);
        let mut mapa = [0u32; 128];
        for &v in self.vlan.iter().flatten().filter(|&&v| v < 4096) {
            mapa[usize::from(v / 32)] |= 1 << (v % 32);
        }
        for (i, palabra) in mapa.iter().enumerate() {
            self.ds.escribir(DS_VLAN + 4 * i, *palabra);
        }
    }

    fn rearmar(&mut self, motivo: &str) -> Result<(), Fallo> {
        self.cuenta.reinicios = self.cuenta.reinicios.saturating_add(1);
        self.diario.anotar(format!("se arma de nuevo: {}", motivo));
        self.armar()
    }

    fn leer_enlace(&mut self) -> Option<EstadoEnlace> {
        let arriba = self.preguntar(CMD_ENLACE) & 1 != 0;
        let estado = if arriba {
            EstadoEnlace { arriba, velocidad: 10_000, duplex: 2 }
        } else {
            EstadoEnlace::default()
        };
        let cambio = estado != self.enlace;
        self.enlace = estado;
        cambio.then_some(estado)
    }

    fn atender_sucesos(&mut self) -> Option<EstadoEnlace> {
        // SEGURIDAD: dentro de la memoria compartida y alineado.
        let sucesos = unsafe { self.ds.leer::<u32>(DS_SUCESOS) };
        if sucesos == 0 {
            return None;
        }
        self.bar1.escribir32(ECR, sucesos);
        let mut enlace = None;
        if sucesos & SUCESO_ENLACE != 0 {
            enlace = self.leer_enlace();
        }
        if sucesos & (SUCESO_ERROR_RX | SUCESO_ERROR_TX) != 0 {
            self.orden(CMD_ESTADO_COLAS);
            // SEGURIDAD: igual.
            let (tx, rx) = unsafe { (self.colas.leer::<u32>(TXQ + 84), self.colas.leer::<u32>(RXQ + 84)) };
            self.diario.avisar(format!("vmxnet3 detuvo una cola: envío {:#x}, recepción {:#x}", tx, rx));
            if let Err(f) = self.rearmar("error de cola") {
                self.diario.avisar(format!("no volvió: {}", f));
                self.ausente = true;
            }
        }
        enlace
    }

    fn recibir(&mut self, tramas: &mut Vec<Trama>) -> bool {
        let mut quedan = false;
        for _ in 0..2 * anillos::RX {
            if tramas.len() >= PRESUPUESTO {
                quedan = true;
                break;
            }
            let Some(c) = self.recepcion.siguiente() else { break };
            if c.primero {
                self.parcial = Some(Armado { datos: c.datos, error: c.error, vlan: None, suma_bien: false });
            } else if let Some(p) = &mut self.parcial {
                if p.datos.len() + c.datos.len() > TRAMA_MAXIMA {
                    p.error = true;
                } else {
                    p.datos.extend_from_slice(&c.datos);
                }
                p.error |= c.error;
            }
            if c.ultimo {
                let Some(mut p) = self.parcial.take() else { continue };
                // La suma y la VLAN vienen en el último.
                (p.vlan, p.suma_bien) = (c.vlan, c.suma_bien);
                if p.error || p.datos.len() < 14 {
                    // Un descriptor sin datos es uno que el aparato salteó.
                    if !p.datos.is_empty() {
                        self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                    }
                    continue;
                }
                self.cuenta.rx_tramas = self.cuenta.rx_tramas.saturating_add(1);
                self.cuenta.rx_bytes = self.cuenta.rx_bytes.saturating_add(p.datos.len() as u64);
                let suma = if p.suma_bien { Suma::Bien } else { Suma::SinComprobar };
                tramas.push(Trama { datos: p.datos, suma, vlan: p.vlan, cola: 0 });
            }
        }
        self.bar0.escribir32(RXPROD1, self.recepcion.ordenes[0].llenar as u32);
        self.bar0.escribir32(RXPROD2, self.recepcion.ordenes[1].llenar as u32);
        quedan
    }
}

/// La suma de la seudocabecera sin el largo, que con TSO pone el aparato en cada
/// segmento.
fn sumar_sin_largo(trama: &mut [u8], lugar: usize, ipv6: bool) -> Option<()> {
    let ip = if trama.get(12..14)? == [0x81, 0x00] { 18 } else { 14 };
    let direcciones = if ipv6 { trama.get(ip + 8..ip + 40)? } else { trama.get(ip + 12..ip + 20)? };
    // Protocolo TCP.
    let mut suma: u32 = 6;
    for par in direcciones.chunks_exact(2) {
        suma = suma.wrapping_add(u32::from(u16::from_be_bytes([par[0], par[1]])));
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xFFFF) + (suma >> 16);
    }
    trama.get_mut(lugar..lugar.checked_add(2)?)?.copy_from_slice(&(suma as u16).to_be_bytes());
    Some(())
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.ausente {
            self.detener();
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            biblioteca::eprintln!("vmxnet3: apagar el bus maestro: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!(
            "VMware vmxnet3: {}, MTU {}, {} vectores {}, modo de recepción {:#x}, {} en vuelo{}",
            self.enlace.texto(),
            self.mtu,
            self.vectores.cantidad(),
            self.vectores.nombre(),
            self.modo_rx,
            self.envios.en_vuelo(),
            if self.suspendido { ", quieta" } else { "" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.detener();
        self.suspendido = true;
        alloc::vec![String::from("vmxnet3 detenida")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.envios.en_vuelo();
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.armar()?;
        self.suspendido = false;
        self.leer_enlace();
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("vmxnet3 armada de nuevo")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from("VMware vmxnet3")
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.bar1.ausente(VRRS) {
            self.ausente = true;
            return None;
        }
        self.leer_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut tramas = Vec::new();
        if self.suspendido || self.ausente {
            return Novedades::default();
        }
        self.cuenta.interrupciones = self.cuenta.interrupciones.saturating_add(1);
        let vector = if self.varios_vectores() && numero == 1 { 1 } else { 0 };
        // Con la línea, leer la causa la baja.
        if self.vectores.es_linea() {
            let _ = self.bar1.leer32(ICR);
        }
        self.bar0.escribir32(IMASK + 8 * vector as usize, 1);
        let enlace = self.atender_sucesos();
        self.envios.recoger();
        if self.recibir(&mut tramas)
            && let Err(f) = self.avisos.avisar(vector, [0; 4])
        {
            self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
        }
        self.bar0.escribir32(IMASK + 8 * vector as usize, 0);
        if let Err(f) = self.vectores.confirmar(vector) {
            self.diario.avisar(format!("{}", f));
        }
        Novedades { tramas, enlace }
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        let largo = envio.datos.len();
        let tope = if envio.segmentar.is_some() { TRAMA_MAXIMA } else { usize::from(self.mtu) + 18 };
        if largo < 14 || largo > tope {
            return Err(ErrorTx::Medida);
        }
        let mut ayudas = Ayudas { vlan: envio.vlan, ..Ayudas::default() };
        let mut copia = None;
        if let Some(s) = envio.suma {
            let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
            if desde > 0x3FF || lugar < desde || lugar + 2 > largo || lugar > 0x3FFF {
                return Err(ErrorTx::NoSoportado);
            }
            (ayudas.modo, ayudas.cabeceras, ayudas.posicion) = (OM_SUMA, u32::from(s.desde), u32::from(s.lugar));
            if let Some(mss) = envio.segmentar {
                let tcp = envio.datos.get(desde + 12).map(|b| usize::from(b >> 4) * 4).ok_or(ErrorTx::NoSoportado)?;
                let cabeceras = desde + tcp;
                if s.protocolo != 6 || mss == 0 || mss > 0x3FFF || cabeceras > 0x3FF || cabeceras > largo {
                    return Err(ErrorTx::NoSoportado);
                }
                (ayudas.modo, ayudas.cabeceras, ayudas.posicion) = (OM_TSO, cabeceras as u32, u32::from(mss));
                let mut datos = Vec::from(envio.datos);
                sumar_sin_largo(&mut datos, lugar, s.ipv6).ok_or(ErrorTx::NoSoportado)?;
                copia = Some(datos);
            }
        } else if envio.segmentar.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let datos = copia.as_deref().unwrap_or(envio.datos);
        self.envios.recoger();
        match self.envios.poner(datos, ayudas) {
            Some(productor) => {
                self.bar0.escribir32(TXPROD, productor);
                self.cuenta.tx_tramas = self.cuenta.tx_tramas.saturating_add(1);
                self.cuenta.tx_bytes = self.cuenta.tx_bytes.saturating_add(largo as u64);
                Ok(())
            }
            None => {
                self.cuenta.tx_errores = self.cuenta.tx_errores.saturating_add(1);
                Err(ErrorTx::ColaLlena)
            }
        }
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65_535,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::G10,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let c = &self.cuenta;
        let mut otros = alloc::vec![(String::from("reinicios"), c.reinicios)];
        let mut perdidas = 0;
        if !self.suspendido && !self.ausente {
            self.orden(CMD_ESTADISTICAS);
            // SEGURIDAD: dentro de la memoria de las colas y alineado.
            let en = |d: usize| unsafe { self.colas.leer::<u64>(d) };
            perdidas = en(RXQ + 88 + 64);
            otros.push((String::from("errores de recepción del anfitrión"), en(RXQ + 88 + 72)));
            otros.push((String::from("errores de envío del anfitrión"), en(TXQ + 88 + 64)));
            otros.push((String::from("descartadas al enviar"), en(TXQ + 88 + 72)));
        }
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: c.rx_errores,
            rx_perdidas: perdidas,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.interrupciones,
            otros,
        }
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        if !self.suspendido {
            self.poner_mac();
        }
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(MTU_MINIMO..=MTU_MAXIMO).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no está entre {} y {}", mtu, MTU_MINIMO, MTU_MAXIMO)));
        }
        self.mtu = mtu;
        if self.suspendido { Ok(()) } else { self.rearmar("cambió el MTU") }
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        let mut modo = RX_UNICAST | RX_DIFUSION;
        // No hay tabla para otras direcciones propias.
        if filtro.promiscuo || !filtro.direcciones.is_empty() {
            modo |= RX_PROMISCUO;
        }
        self.grupos_puestos = 0;
        if filtro.todos_los_grupos || filtro.grupos.len() > MAX_GRUPOS {
            modo |= RX_TODOS_LOS_GRUPOS;
        } else if !filtro.grupos.is_empty() {
            modo |= RX_MULTICAST;
            for (i, g) in filtro.grupos.iter().enumerate() {
                self.grupos.copiar_a(i * 6, g);
            }
            self.grupos_puestos = filtro.grupos.len() as u16;
        }
        self.modo_rx = modo;
        if !self.suspendido {
            self.escribir_filtros();
            self.orden(CMD_FILTRO);
            self.orden(CMD_MODO_RX);
        }
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        let habia = self.vlan.is_some();
        self.vlan = vlan.map(Vec::from);
        if self.suspendido {
            return Ok(());
        }
        // Quitar etiquetas se decide al habilitar; la tabla, en marcha.
        if habia != self.vlan.is_some() {
            return self.rearmar("cambió el trato de las VLAN");
        }
        self.escribir_filtros();
        self.orden(CMD_FILTRO_VLAN);
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let bar0 = Registros::bar(&aparato, 0, RXPROD2 + 8)?;
    let bar1 = Registros::bar(&aparato, 1, ECR + 4)?;
    let version = bar1.leer32(VRRS);
    if version & 1 == 0 {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("vmxnet3 sin la revisión 1: {:#x}", version)));
    }
    bar1.escribir32(VRRS, 1);
    let upt = bar1.leer32(UVRS);
    if upt & 1 == 0 {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("vmxnet3 sin UPT 1: {:#x}", upt)));
    }
    bar1.escribir32(UVRS, 1);
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let ds = dma.coherente(4096)?;
    let colas = dma.coherente(COLAS_LARGO)?;
    let grupos = dma.coherente(MAX_GRUPOS * 6)?;
    let envios = Envios::nuevos(&dma)?;
    let recepcion = Recepcion::nueva(&dma)?;
    let vectores = Vectores::pedir(&aparato, &avisos, 0, 2, 1)?;
    let mut modulo = Modulo {
        aparato,
        bar0,
        bar1,
        ds,
        colas,
        grupos,
        envios,
        recepcion,
        vectores,
        avisos,
        mac: [0; 6],
        mtu: 1500,
        modo_rx: RX_UNICAST | RX_DIFUSION | RX_TODOS_LOS_GRUPOS,
        grupos_puestos: 0,
        vlan: None,
        enlace: EstadoEnlace::default(),
        parcial: None,
        suspendido: false,
        ausente: false,
        cuenta: Cuenta::default(),
        diario,
    };
    modulo.detener();
    let (baja, alta) = (modulo.preguntar(CMD_MACL).to_le_bytes(), modulo.preguntar(CMD_MACH).to_le_bytes());
    modulo.mac = [baja[0], baja[1], baja[2], baja[3], alta[0], alta[1]];
    if modulo.mac == [0; 6] || modulo.mac[0] & 1 != 0 {
        return Err(Fallo::protocolo("vmxnet3 no dio una dirección MAC válida"));
    }
    modulo.armar()?;
    modulo.leer_enlace();
    let descripcion = modulo.describir();
    modulo.diario.anotar(descripcion);
    Ok(Box::new(modulo))
}
