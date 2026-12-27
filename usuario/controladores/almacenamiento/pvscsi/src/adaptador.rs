//! Órdenes del adaptador, sus tres anillos y lo que `hba` pide del hardware.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, InfoUnidad, Limites, Lugar, Sentido, Transporte, sabe};
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use hba::util::{le16, le32, pon32, pon64};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::{Rarezas, Resultado};

const ORDEN: usize = 0x0000;
const DATO_DE_ORDEN: usize = 0x0004;
const ESTADO_DE_ORDEN: usize = 0x0008;
const ESTADO_DE_INTERRUPCION: usize = 0x100c;
const MASCARA: usize = 0x2010;
const EMPUJE_LENTO: usize = 0x3014;
const EMPUJE_RAPIDO: usize = 0x4018;
const REGISTROS: usize = 0x4020;

const REINICIAR_ADAPTADOR: u32 = 1;
const ARMAR_ANILLOS: u32 = 3;
const REINICIAR_BUS: u32 = 4;
const REINICIAR_APARATO: u32 = 5;
const ABORTAR: u32 = 6;
const ARMAR_AVISOS: u32 = 8;
const MAXIMO_DE_DESTINOS: u32 = 11;

/// Terminadas y mensajes.
const TODAS: u32 = 0xf;

const PAGINA: usize = 4096;
const PAGINAS: usize = 2;
const PEDIDO: usize = 128;
const RESPUESTA: usize = 32;
const MENSAJE: usize = 128;

/// Estado compartido de los anillos.
const PRODUCE_PEDIDOS: usize = 0;
const LOG_PEDIDOS: usize = 8;
const PRODUCE_RESPUESTAS: usize = 12;
const CONSUME_RESPUESTAS: usize = 16;
const LOG_RESPUESTAS: usize = 20;
const PRODUCE_MENSAJES: usize = 128;
const CONSUME_MENSAJES: usize = 132;
const LOG_MENSAJES: usize = 136;

const CON_LISTA: u32 = 1 << 0;
const SIN_DATOS: u32 = 1 << 2;
const AL_HUESPED: u32 = 1 << 3;
const AL_APARATO: u32 = 1 << 4;
const COLA_SIMPLE: u8 = 0x20;

const BTSTAT_BIEN: u16 = 0x00;
const BTSTAT_ENLAZADA: u16 = 0x0a;
const BTSTAT_ENLAZADA_CON_MARCA: u16 = 0x0b;
const BTSTAT_FALTAN_DATOS: u16 = 0x0c;
const BTSTAT_SIN_DESTINO: u16 = 0x11;
const BTSTAT_SOBRAN_DATOS: u16 = 0x12;
const BTSTAT_REINICIO_MANDADO: u16 = 0x22;
const BTSTAT_REINICIO_RECIBIDO: u16 = 0x23;
const BTSTAT_REINICIO_DE_BUS: u16 = 0x25;
const BTSTAT_COLA_ABORTADA: u16 = 0x26;
const BTSTAT_PLAZO: u16 = 0x30;

const ORDENES: u16 = 60;
const PROPIA: u16 = ORDENES;
/// Por ranura: el sentido y la lista de tramos.
const POR_ORDEN: usize = PAGINA;
const SENTIDO: usize = 0;
const LARGO_SENTIDO: usize = 96;
const LISTA: usize = 2048;
const MAX_TRAMOS: u32 = 128;
const MAX_BYTES: u32 = 1 << 20;

pub struct Pvscsi {
    aparato: Aparato,
    regs: Registros,
    vectores: Vectores,
    dma: Dma,
    estado: Coherente,
    pedidos: Coherente,
    respuestas: Coherente,
    mensajes: Coherente,
    por_orden: Coherente,
    datos: Coherente,
    hay_mensajes: bool,
    destinos: u32,
    /// Lo pedido en cada ranura ocupada: destino y largo.
    en_vuelo: Vec<Option<(u64, u32)>>,
    propia: Option<Final>,
    hechos: Vec<Hecho>,
    /// Posiciones propias de los anillos.
    producidos: u32,
    consumidos: u32,
    avisados: u32,
    cambio: bool,
    ausente: bool,
    parado: bool,
    _avisos: Avisos,
}

impl Pvscsi {
    pub fn abrir(aparato: Aparato, avisos: Avisos) -> Result<Pvscsi, Fallo> {
        Capacidades::de(&aparato).despertar()?;
        let (_, regs) = Registros::primero(&aparato, REGISTROS)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let mut en_vuelo = Vec::new();
        en_vuelo.resize(usize::from(ORDENES) + 1, None);
        let mut p = Pvscsi {
            estado: dma.coherente(PAGINA)?,
            pedidos: dma.coherente(PAGINAS * PAGINA)?,
            respuestas: dma.coherente(PAGINAS * PAGINA)?,
            mensajes: dma.coherente(PAGINA)?,
            por_orden: dma.coherente((usize::from(ORDENES) + 1) * POR_ORDEN)?,
            datos: dma.coherente(PAGINA)?,
            aparato,
            regs,
            vectores,
            dma,
            hay_mensajes: false,
            destinos: 16,
            en_vuelo,
            propia: None,
            hechos: Vec::new(),
            producidos: 0,
            consumidos: 0,
            avisados: 0,
            cambio: false,
            ausente: false,
            parado: false,
            _avisos: avisos,
        };
        p.aparato.bus_maestro(true).con("encender el bus maestro")?;
        p.armar()?;
        Ok(p)
    }

    fn orden(&self, orden: u32, datos: &[u8]) {
        self.regs.escribir32(ORDEN, orden);
        for palabra in datos.chunks_exact(4) {
            self.regs.escribir32(DATO_DE_ORDEN, u32::from_le_bytes([palabra[0], palabra[1], palabra[2], palabra[3]]));
        }
    }

    fn reiniciar_adaptador(&mut self) {
        self.regs.escribir32(MASCARA, 0);
        self.orden(REINICIAR_ADAPTADOR, &[]);
        let _ = self.regs.leer32(ESTADO_DE_INTERRUPCION);
    }

    /// Reinicia y vuelve a dar los anillos.
    fn armar(&mut self) -> Result<(), Fallo> {
        self.reiniciar_adaptador();
        for m in [&self.estado, &self.pedidos, &self.respuestas, &self.mensajes] {
            m.poner_cero(0, m.largo());
        }
        (self.producidos, self.consumidos, self.avisados) = (0, 0, 0);
        self.en_vuelo.fill(None);
        self.hechos.clear();
        self.orden(MAXIMO_DE_DESTINOS, &[]);
        let n = self.regs.leer32(ESTADO_DE_ORDEN);
        self.destinos = if n == u32::MAX || n == 0 { 16 } else { n.min(64) };

        // Cantidad de páginas de cada anillo, la del estado y las de cada uno.
        let mut d = [0u8; 16 + 64 * 8];
        pon32(&mut d, 0, PAGINAS as u32);
        pon32(&mut d, 4, PAGINAS as u32);
        pon64(&mut d, 8, self.estado.bus() >> 12);
        for i in 0..PAGINAS {
            pon64(&mut d, 16 + i * 8, self.pedidos.bus_en(i * PAGINA) >> 12);
            pon64(&mut d, 16 + 32 * 8 + i * 8, self.respuestas.bus_en(i * PAGINA) >> 12);
        }
        self.orden(ARMAR_ANILLOS, &d);

        self.regs.escribir32(ORDEN, ARMAR_AVISOS);
        self.hay_mensajes = self.regs.leer32(ESTADO_DE_ORDEN) != u32::MAX;
        if self.hay_mensajes {
            let mut d = [0u8; 8 + 16 * 8];
            pon32(&mut d, 0, 1);
            pon64(&mut d, 8, self.mensajes.bus() >> 12);
            self.orden(ARMAR_AVISOS, &d);
        }
        let log = self.estado.leer32(LOG_PEDIDOS);
        if !(1..=8).contains(&log) {
            return Err(Fallo::protocolo(format!("PVSCSI no tomó los anillos (tamaño de pedidos 2^{})", log)));
        }
        self.regs.escribir32(ESTADO_DE_INTERRUPCION, TODAS);
        self.regs.escribir32(MASCARA, TODAS);
        self.parado = false;
        self.cambio = true;
        Ok(())
    }

    fn entrada(&self, log: usize, i: u32, paso: usize, paginas: usize) -> usize {
        let cuantas = (paginas * PAGINA / paso) as u32;
        let n = 1u32.checked_shl(self.estado.leer32(log)).unwrap_or(1).clamp(1, cuantas);
        (i % n) as usize * paso
    }

    /// Pone una orden en el anillo de pedidos.
    fn pedir(&mut self, ranura: u16, destino: u64, cdb: &[u8], tramos: &[(u64, u32)], sentido: Sentido) -> Result<(), FalloOrden> {
        if cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes"));
        }
        if tramos.len() > MAX_TRAMOS as usize {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "demasiados tramos"));
        }
        let base = usize::from(ranura) * POR_ORDEN;
        let largo = tramos.iter().fold(0u32, |s, t| s.saturating_add(t.1));
        let mut e = [0u8; PEDIDO];
        pon64(&mut e, 0, u64::from(ranura) + 1);
        pon64(&mut e, 16, u64::from(largo));
        self.por_orden.poner_cero(base + SENTIDO, LARGO_SENTIDO);
        pon64(&mut e, 24, self.por_orden.bus_en(base + SENTIDO));
        pon32(&mut e, 32, LARGO_SENTIDO as u32);
        let mut banderas = match sentido {
            _ if largo == 0 => SIN_DATOS,
            Sentido::AlAparato => AL_APARATO,
            _ => AL_HUESPED,
        };
        match tramos {
            [] => {}
            [(bus, _)] => pon64(&mut e, 8, *bus),
            _ => {
                for (i, (bus, n)) in tramos.iter().enumerate() {
                    let mut s = [0u8; 16];
                    pon64(&mut s, 0, *bus);
                    pon32(&mut s, 8, *n);
                    self.por_orden.copiar_a(base + LISTA + i * 16, &s);
                }
                pon64(&mut e, 8, self.por_orden.bus_en(base + LISTA));
                banderas |= CON_LISTA;
            }
        }
        pon32(&mut e, 36, banderas);
        e[40..40 + cdb.len()].copy_from_slice(cdb);
        e[56] = cdb.len() as u8;
        // LUN plano en el segundo byte.
        e[58] = destino as u8;
        e[65] = COLA_SIMPLE;
        e[67] = (destino >> 8) as u8;
        self.pedidos.copiar_a(self.entrada(LOG_PEDIDOS, self.producidos, PEDIDO, PAGINAS), &e);
        self.en_vuelo[usize::from(ranura)] = Some((destino, largo));
        self.producidos = self.producidos.wrapping_add(1);
        dma::publicar();
        self.estado.escribir::<u32>(PRODUCE_PEDIDOS, self.producidos);
        Ok(())
    }

    fn avisar(&mut self, rapido: bool) {
        if self.avisados != self.producidos {
            self.avisados = self.producidos;
            dma::barrera();
            self.regs.escribir32(if rapido { EMPUJE_RAPIDO } else { EMPUJE_LENTO }, 0);
        }
    }

    fn resultado(&self, ranura: u16, r: &[u8], pedido: u32) -> Final {
        let movido = u32::try_from(u64::from(le32(r, 8)) | u64::from(le32(r, 12)) << 32).unwrap_or(u32::MAX).min(pedido);
        let largo_sentido = (le32(r, 16) as usize).min(LARGO_SENTIDO);
        let (host, scsi) = (le16(r, 20), le16(r, 22) as u8);
        let hecha = |resto| {
            let mut sentido = alloc::vec![0u8; if scsi == scsi::estado::REVISAR { largo_sentido } else { 0 }];
            self.por_orden.copiar_de(usize::from(ranura) * POR_ORDEN + SENTIDO, &mut sentido);
            Final::Scsi(Resultado { estado: scsi, sentido, resto })
        };
        let fallo = |clase, texto: &str| Final::Fallo(FalloOrden::nuevo(clase, String::from(texto)));
        match host {
            // Sin error del adaptador la cuenta de bytes no es de fiar.
            BTSTAT_BIEN | BTSTAT_ENLAZADA | BTSTAT_ENLAZADA_CON_MARCA => hecha(0),
            BTSTAT_FALTAN_DATOS => hecha(pedido - movido),
            BTSTAT_SIN_DESTINO => fallo(ClaseFallo::Ausente, "no hay ese destino"),
            BTSTAT_SOBRAN_DATOS => fallo(ClaseFallo::Argumento, "la orden pide más datos de los que trae"),
            BTSTAT_REINICIO_MANDADO | BTSTAT_REINICIO_RECIBIDO | BTSTAT_REINICIO_DE_BUS => Final::Repetir,
            BTSTAT_COLA_ABORTADA => fallo(ClaseFallo::Cancelada, "el anfitrión la abortó"),
            BTSTAT_PLAZO => fallo(ClaseFallo::Plazo, "el anfitrión la dio por vencida"),
            otro => Final::Fallo(FalloOrden::nuevo(ClaseFallo::Aparato, format!("PVSCSI: estado del adaptador {:#x}", otro))),
        }
    }

    fn cosechar(&mut self) {
        let producidas = self.estado.leer32(PRODUCE_RESPUESTAS);
        dma::recoger();
        // Nunca más de las que puede haber en curso.
        let hay = producidas.wrapping_sub(self.consumidos).min(u32::from(ORDENES) + 1);
        for _ in 0..hay {
            let mut r = [0u8; RESPUESTA];
            self.respuestas.copiar_de(self.entrada(LOG_RESPUESTAS, self.consumidos, RESPUESTA, PAGINAS), &mut r);
            self.consumidos = self.consumidos.wrapping_add(1);
            let contexto = u64::from(le32(&r, 0)) | u64::from(le32(&r, 4)) << 32;
            let Some(ranura) = contexto.checked_sub(1).and_then(|c| u16::try_from(c).ok()) else { continue };
            let Some((_, pedido)) = self.en_vuelo.get_mut(usize::from(ranura)).and_then(Option::take) else { continue };
            let fin = self.resultado(ranura, &r, pedido);
            if ranura == PROPIA {
                self.propia = Some(fin);
            } else {
                self.hechos.push(Hecho { ranura, fin });
            }
        }
        if hay != 0 {
            dma::barrera();
            self.estado.escribir::<u32>(CONSUME_RESPUESTAS, self.consumidos);
        }
    }

    fn mensajes(&mut self) {
        if !self.hay_mensajes {
            return;
        }
        let producidos = self.estado.leer32(PRODUCE_MENSAJES);
        dma::recoger();
        let mut consumidos = self.estado.leer32(CONSUME_MENSAJES);
        let cuantos = producidos.wrapping_sub(consumidos).min((PAGINA / MENSAJE) as u32);
        for _ in 0..cuantos {
            let mut m = [0u8; 4];
            self.mensajes.copiar_de(self.entrada(LOG_MENSAJES, consumidos, MENSAJE, 1), &mut m);
            // Aparato agregado o quitado.
            if matches!(u32::from_le_bytes(m), 0 | 1) {
                self.cambio = true;
            }
            consumidos = consumidos.wrapping_add(1);
        }
        if cuantos != 0 {
            dma::barrera();
            self.estado.escribir::<u32>(CONSUME_MENSAJES, consumidos);
        }
    }

    fn unidades(&mut self, objetivo: u8) -> Result<Vec<u64>, Fallo> {
        let destino = u64::from(objetivo) << 8;
        let largo = self.datos.largo();
        let cdb = scsi::cdb::listar_luns(largo as u32);
        self.datos.poner_cero(0, largo);
        self.propia = None;
        let tramos = [(self.datos.bus(), largo as u32)];
        self.pedir(PROPIA, destino, &cdb, &tramos, Sentido::DelAparato).map_err(|f| Fallo::protocolo(f.texto))?;
        self.avisar(false);
        let llego = espera::hasta(5_000_000, || {
            self.cosechar();
            self.propia.is_some()
        });
        if !llego {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("REPORT LUNS al destino {} no terminó", objetivo)));
        }
        match self.propia.take() {
            Some(Final::Scsi(r)) if r.estado == scsi::estado::BIEN => {
                let mut b = alloc::vec![0u8; largo];
                self.datos.copiar_de(0, &mut b);
                Ok(scsi::datos::luns(&b).into_iter().filter_map(scsi::datos::lun_simple).map(u64::from).collect())
            }
            Some(Final::Scsi(r)) if r.estado == scsi::estado::REVISAR => Ok(alloc::vec![0]),
            _ => Ok(Vec::new()),
        }
    }
}

impl Adaptador for Pvscsi {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        self.vectores.modo()
    }

    fn ranuras(&self) -> u16 {
        ORDENES
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        if p.ranura >= ORDENES || self.parado {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "PVSCSI no puede tomar la orden"));
        }
        let tramos: Vec<(u64, u32)> = p.tramos.iter().map(|t| (t.bus, t.largo as u32)).collect();
        self.pedir(p.ranura, p.destino, p.cdb, &tramos, p.direccion)?;
        // Lectura o escritura de datos: el aviso rápido.
        let rapido = matches!(p.cdb.first(), Some(0x08 | 0x0a | 0x28 | 0x2a | 0xa8 | 0xaa | 0x88 | 0x8a));
        self.avisar(rapido);
        Ok(())
    }

    fn empujar(&mut self) {}

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        if !self.parado {
            self.cosechar();
        }
        hechos.append(&mut self.hechos);
    }

    fn atender(&mut self, _numero: u32) {
        if self.parado {
            return;
        }
        let causa = self.regs.leer32(ESTADO_DE_INTERRUPCION);
        if causa == u32::MAX {
            self.ausente = true;
            return;
        }
        if causa & TODAS != 0 {
            self.regs.escribir32(ESTADO_DE_INTERRUPCION, causa & TODAS);
        }
        if let Err(f) = self.vectores.confirmar(0) {
            biblioteca::eprintln!("pvscsi: {}", f);
        }
        self.cosechar();
        self.mensajes();
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if !self.parado {
            if self.regs.leer32(ESTADO_DE_INTERRUPCION) == u32::MAX {
                self.ausente = true;
            } else {
                self.mensajes();
            }
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        let mut hallados = Vec::new();
        for objetivo in 0..self.destinos as u8 {
            for unidad in self.unidades(objetivo)? {
                let Ok(corta) = u8::try_from(unidad) else { continue };
                let base = InfoUnidad {
                    transporte: Transporte::Scsi,
                    lugar: Lugar { puerto: 0, objetivo: u32::from(objetivo), unidad: u64::from(corta) },
                    limites: Limites {
                        sectores: MAX_BYTES / 512,
                        tramos: MAX_TRAMOS,
                        bytes_tramo: 65536,
                        alineacion: 4,
                        frontera: 0,
                        sin_huecos: 0,
                        profundidad: u32::from(ORDENES) - 1,
                    },
                    sabe: sabe::COLA,
                    ..InfoUnidad::default()
                };
                let clave = u64::from(objetivo) << 8 | u64::from(corta);
                hallados.push(Hallado { clave, base, rarezas: Rarezas::default(), estado: 0 });
            }
        }
        Ok(hallados)
    }

    fn abortar(&mut self, ranura: u16) -> Result<(), Fallo> {
        let Some(&Some((destino, _))) = self.en_vuelo.get(usize::from(ranura)) else { return Ok(()) };
        let mut d = [0u8; 16];
        pon64(&mut d, 0, u64::from(ranura) + 1);
        pon32(&mut d, 8, (destino >> 8) as u32);
        self.orden(ABORTAR, &d);
        Ok(())
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        let mut d = [0u8; 12];
        pon32(&mut d, 0, (destino >> 8) as u32);
        d[5] = destino as u8;
        self.orden(REINICIAR_APARATO, &d);
        Ok(())
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.orden(REINICIAR_BUS, &[]);
        self.cosechar();
        self.armar().con("al reiniciar PVSCSI")
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn suspender(&mut self) {
        self.reiniciar_adaptador();
        self.parado = true;
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.armar()?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if !self.parado {
            self.suspender();
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            biblioteca::eprintln!("pvscsi: no se apagó el bus maestro: {}", e.nombre());
        }
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "PVSCSI de VMware: hasta {} destinos, interrupción {}{}",
            self.destinos,
            self.vectores.nombre(),
            if self.hay_mensajes { ", con avisos de cambios" } else { "" }
        )
    }
}

impl Drop for Pvscsi {
    fn drop(&mut self) {
        self.apagar();
    }
}
