//! Sus cuatro registros de puertos, los buzones y los bloques de orden (CCB).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, InfoUnidad, Limites, Lugar, Sentido, Transporte, sabe};
use controlador::pci::{Capacidades, Coherente, Dma, Vectores, dma};
use controlador::remoto::acpi::Puertos;
use controlador::{Avisos, Causa, Con, Fallo, espera};
use hba::util::{le32, pon32};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::{Rarezas, Resultado};

/// Control (escritura) y estado (lectura).
const CONTROL: u16 = 0;
const ESTADO: u16 = 0;
/// Orden y parámetros (escritura) y respuesta (lectura).
const ORDEN: u16 = 1;
const INTERRUPCION: u16 = 2;

const CONTROL_LIMPIAR: u8 = 1 << 5;
const CONTROL_REINICIO: u8 = 1 << 7;

const ORDEN_INVALIDA: u8 = 1 << 0;
const HAY_RESPUESTA: u8 = 1 << 2;
const PARAMETRO_OCUPADO: u8 = 1 << 3;
const LISTO: u8 = 1 << 4;
const DIAGNOSTICO_FALLO: u8 = 1 << 6;
const DIAGNOSTICANDO: u8 = 1 << 7;

const LLEGO_BUZON: u8 = 1 << 0;
const ORDEN_HECHA: u8 = 1 << 2;
const BUS_REINICIADO: u8 = 1 << 3;
const VALIDA: u8 = 1 << 7;

const EJECUTAR_BUZON: u8 = 0x02;
const PREGUNTAR_CONFIGURACION: u8 = 0x0b;
const INICIAR_BUZONES: u8 = 0x81;
const ORDEN_ESTRICTO: u8 = 0x8f;

/// CCB con restante, sin lista y con lista de tramos.
const CCB_SIN_LISTA: u8 = 0x03;
const CCB_CON_LISTA: u8 = 0x04;
const ENTRA: u8 = 1 << 3;
const SALE: u8 = 2 << 3;
const SIN_DATOS: u8 = 3 << 3;

const SALIDA_LANZAR: u8 = 0x01;
const SALIDA_ABORTAR: u8 = 0x02;
const ENTRADA_NO_ESTABA: u8 = 0x03;
const ENTRADA_NO_VALIDO: u8 = 0x05;
const ENTRADA_ABORTADA: u8 = 0x02;

const HBA_BIEN: u8 = 0x00;
const HBA_ENLAZADA: u8 = 0x0a;
const HBA_ENLAZADA_CON_MARCA: u8 = 0x0b;
const HBA_FALTAN_DATOS: u8 = 0x0c;
const HBA_SIN_DESTINO: u8 = 0x11;
/// También lo da por datos de menos.
const HBA_SOBRAN_DATOS: u8 = 0x12;
const HBA_REINICIADO: u8 = 0x22;
const HBA_REINICIADO_POR_OTRO: u8 = 0x23;
const HBA_APARATO_REINICIADO: u8 = 0x25;
const HBA_COLA_ABORTADA: u8 = 0x26;
const HBA_PLAZO: u8 = 0x30;

const BUZONES: u16 = 32;
const BUZON: usize = 8;
const ORDENES: u16 = 30;
const PROPIA: u16 = ORDENES;
const POR_ORDEN: usize = 1024;
const CCB: usize = 40;
const SENTIDO: usize = 64;
const LARGO_SENTIDO: usize = 96;
const LISTA: usize = 256;
const MAX_TRAMOS: u32 = ((POR_ORDEN - LISTA) / 8) as u32;
const MAX_CDB: usize = 12;
const DESTINOS: u8 = 16;

fn a_u32(bus: u64) -> u32 {
    // El dominio es de 32 bits.
    u32::try_from(bus).unwrap_or(0)
}

pub struct BusLogic {
    aparato: Aparato,
    puertos: Puertos,
    vectores: Vectores,
    dma: Dma,
    /// Buzones de salida y a continuación los de entrada.
    buzones: Coherente,
    ordenes: Coherente,
    datos: Coherente,
    salida: u16,
    entrada: u16,
    /// Lo pedido en cada ranura ocupada.
    en_vuelo: Vec<Option<u32>>,
    propia: Option<Final>,
    hechos: Vec<Hecho>,
    reiniciado: bool,
    cambio: bool,
    ausente: bool,
    parado: bool,
    _avisos: Avisos,
}

impl BusLogic {
    pub fn abrir(aparato: Aparato, avisos: Avisos) -> Result<BusLogic, Fallo> {
        Capacidades::de(&aparato).despertar()?;
        // El BAR 0 es de puertos; pedirlo los habilita.
        let (memoria, largo) = aparato.bar(0).con("AparatoBar(0)")?;
        if memoria.is_some() || largo < 4 {
            return Err(Fallo::no_soportado("el BAR 0 de la BusLogic no es de puertos de E/S"));
        }
        let base = aparato.config_leer(0x10, 4).con("AparatoConfigLeer")? as u32 & !3;
        let base = u16::try_from(base).map_err(|_| Fallo::protocolo("el BAR 0 de la BusLogic no es un puerto"))?;
        // SEGURIDAD: el núcleo los habilitó con `bar` y `aparato` los mantiene.
        let puertos = unsafe { Puertos::habilitados(base, 4, Box::new(())) };
        let dma = Dma::nuevo(&aparato, 32)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let mut en_vuelo = Vec::new();
        en_vuelo.resize(usize::from(ORDENES) + 1, None);
        let mut b = BusLogic {
            buzones: dma.coherente(usize::from(BUZONES) * BUZON * 2)?,
            ordenes: dma.coherente((usize::from(ORDENES) + 1) * POR_ORDEN)?,
            datos: dma.coherente(4096)?,
            aparato,
            puertos,
            vectores,
            dma,
            salida: 0,
            entrada: 0,
            en_vuelo,
            propia: None,
            hechos: Vec::new(),
            reiniciado: false,
            cambio: false,
            ausente: false,
            parado: false,
            _avisos: avisos,
        };
        b.aparato.bus_maestro(true).con("encender el bus maestro")?;
        b.armar()?;
        Ok(b)
    }

    fn estado(&self) -> u8 {
        self.puertos.leer8(ESTADO).unwrap_or(0xff)
    }

    fn causa(&self) -> u8 {
        self.puertos.leer8(INTERRUPCION).unwrap_or(0xff)
    }

    fn controlar(&self, v: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(CONTROL, v)
    }

    /// Reinicio completo: suelta los buzones y todo lo que tenía en curso.
    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        self.controlar(CONTROL_REINICIO)?;
        // El diagnóstico tarda en aparecer, y en un emulado puede no verse.
        espera::hasta(100_000, || self.estado() & DIAGNOSTICANDO != 0);
        espera::exigir("el diagnóstico de la BusLogic", 10_000_000, || self.estado() & DIAGNOSTICANDO == 0)?;
        espera::exigir("que la BusLogic quede lista", 2_000_000, || self.estado() & (LISTO | DIAGNOSTICO_FALLO | HAY_RESPUESTA) != 0)?;
        let e = self.estado();
        if e == 0xff || e & DIAGNOSTICO_FALLO != 0 || e & LISTO == 0 {
            return Err(Fallo::protocolo(format!("la BusLogic no pasó su diagnóstico (estado {:#04x})", e)));
        }
        Ok(())
    }

    /// Manda una orden al adaptador y lee su respuesta.
    fn preguntar(&mut self, orden: u8, parametros: &[u8], respuesta: &mut [u8]) -> Result<(), Fallo> {
        espera::exigir("que la BusLogic acepte una orden", 1_000_000, || {
            let e = self.estado();
            e & LISTO != 0 && e & PARAMETRO_OCUPADO == 0
        })?;
        self.puertos.escribir8(ORDEN, orden)?;
        for p in parametros {
            espera::exigir("que la BusLogic tome un parámetro", 1_000_000, || {
                self.estado() & PARAMETRO_OCUPADO == 0 || self.causa() & ORDEN_HECHA != 0
            })?;
            if self.causa() & ORDEN_HECHA != 0 {
                break;
            }
            self.puertos.escribir8(ORDEN, *p)?;
        }
        let mut leidos = 0;
        let fin = espera::hasta(1_000_000, || {
            if self.causa() & ORDEN_HECHA != 0 {
                return true;
            }
            if self.estado() & HAY_RESPUESTA != 0 {
                let v = self.puertos.leer8(ORDEN).unwrap_or(0);
                if let Some(r) = respuesta.get_mut(leidos) {
                    *r = v;
                }
                leidos += 1;
            }
            false
        });
        let invalida = self.estado() & ORDEN_INVALIDA != 0;
        self.controlar(CONTROL_LIMPIAR)?;
        if !fin || invalida || leidos < respuesta.len() {
            return Err(Fallo::protocolo(format!("la BusLogic no contestó bien la orden {:#04x}", orden)));
        }
        Ok(())
    }

    fn armar(&mut self) -> Result<(), Fallo> {
        self.reiniciar_chip()?;
        let mut configuracion = [0u8; 3];
        self.preguntar(PREGUNTAR_CONFIGURACION, &[], &mut configuracion)?;
        self.buzones.poner_cero(0, self.buzones.largo());
        (self.salida, self.entrada) = (0, 0);
        self.en_vuelo.fill(None);
        self.hechos.clear();
        self.reiniciado = false;
        let base = a_u32(self.buzones.bus()).to_le_bytes();
        self.preguntar(INICIAR_BUZONES, &[BUZONES as u8, base[0], base[1], base[2], base[3]], &mut [])?;
        self.preguntar(ORDEN_ESTRICTO, &[1], &mut [])?;
        self.parado = false;
        self.cambio = true;
        Ok(())
    }

    fn ccb_en(&self, ranura: u16) -> u32 {
        a_u32(self.ordenes.bus_en(usize::from(ranura) * POR_ORDEN))
    }

    /// Pone un buzón de salida y le avisa.
    fn al_buzon(&mut self, ccb: u32, accion: u8) -> Result<(), Fallo> {
        let d = usize::from(self.salida) * BUZON;
        let mut actual = [0u8; BUZON];
        self.buzones.copiar_de(d, &mut actual);
        if actual[7] != 0 {
            return Err(Fallo::nuevo(Causa::Lleno, "la BusLogic no vacía sus buzones"));
        }
        self.buzones.copiar_a(d, &ccb.to_le_bytes());
        dma::publicar();
        // La acción va después: con ella el adaptador lo toma.
        self.buzones.escribir::<u8>(d + 7, accion);
        dma::barrera();
        self.puertos.escribir8(ORDEN, EJECUTAR_BUZON)?;
        self.salida = (self.salida + 1) % BUZONES;
        Ok(())
    }

    fn lanzar(&mut self, ranura: u16, destino: u64, cdb: &[u8], tramos: &[(u64, u32)], sentido: Sentido) -> Result<(), FalloOrden> {
        if cdb.len() > MAX_CDB {
            return Err(FalloOrden::no_soportado("un CDB de más de 12 bytes"));
        }
        if tramos.len() > MAX_TRAMOS as usize || tramos.iter().any(|t| t.0 > u64::from(u32::MAX)) {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la memoria no le sirve a la BusLogic"));
        }
        let base = usize::from(ranura) * POR_ORDEN;
        let largo = tramos.iter().fold(0u32, |s, t| s.saturating_add(t.1));
        let mut c = [0u8; CCB];
        c[0] = CCB_SIN_LISTA;
        c[1] = match sentido {
            _ if largo == 0 => SIN_DATOS,
            Sentido::AlAparato => SALE,
            _ => ENTRA,
        };
        c[2] = cdb.len() as u8;
        c[3] = LARGO_SENTIDO as u8;
        match tramos {
            [] => {}
            [(bus, n)] => {
                pon32(&mut c, 4, *n);
                pon32(&mut c, 8, a_u32(*bus));
            }
            _ => {
                c[0] = CCB_CON_LISTA;
                for (i, (bus, n)) in tramos.iter().enumerate() {
                    let mut s = [0u8; 8];
                    pon32(&mut s, 0, *n);
                    pon32(&mut s, 4, a_u32(*bus));
                    self.ordenes.copiar_a(base + LISTA + i * 8, &s);
                }
                // En la lista, el largo es el de la lista.
                pon32(&mut c, 4, (tramos.len() * 8) as u32);
                pon32(&mut c, 8, a_u32(self.ordenes.bus_en(base + LISTA)));
            }
        }
        c[16] = (destino >> 8) as u8;
        c[17] = destino as u8 & 0x1f;
        c[18..18 + cdb.len()].copy_from_slice(cdb);
        pon32(&mut c, 36, a_u32(self.ordenes.bus_en(base + SENTIDO)));
        self.ordenes.poner_cero(base + SENTIDO, LARGO_SENTIDO);
        self.ordenes.copiar_a(base, &c);
        self.en_vuelo[usize::from(ranura)] = Some(largo);
        self.al_buzon(self.ccb_en(ranura), SALIDA_LANZAR).map_err(|f| {
            self.en_vuelo[usize::from(ranura)] = None;
            FalloOrden::from(f)
        })
    }

    fn resultado(&self, ranura: u16, hba_estado: u8, estado: u8, pedido: u32) -> Final {
        let base = usize::from(ranura) * POR_ORDEN;
        let mut c = [0u8; CCB];
        self.ordenes.copiar_de(base, &mut c);
        // El adaptador deja en el largo lo que faltó.
        let resto = if pedido == 0 { 0 } else { le32(&c, 4).min(pedido) };
        let hecha = || {
            let mut sentido = alloc::vec![0u8; if estado == scsi::estado::REVISAR { LARGO_SENTIDO } else { 0 }];
            self.ordenes.copiar_de(base + SENTIDO, &mut sentido);
            Final::Scsi(Resultado { estado, sentido, resto })
        };
        let fallo = |clase, texto: &str| Final::Fallo(FalloOrden::nuevo(clase, String::from(texto)));
        match hba_estado {
            HBA_BIEN | HBA_ENLAZADA | HBA_ENLAZADA_CON_MARCA | HBA_FALTAN_DATOS => hecha(),
            HBA_SOBRAN_DATOS if resto != 0 => hecha(),
            HBA_SOBRAN_DATOS => fallo(ClaseFallo::Argumento, "la orden pide más datos de los que trae"),
            HBA_SIN_DESTINO => fallo(ClaseFallo::Ausente, "no hay ese destino"),
            HBA_REINICIADO | HBA_REINICIADO_POR_OTRO | HBA_APARATO_REINICIADO => Final::Repetir,
            HBA_COLA_ABORTADA => fallo(ClaseFallo::Cancelada, "el adaptador la abortó"),
            HBA_PLAZO => fallo(ClaseFallo::Plazo, "el adaptador la dio por vencida"),
            otro => Final::Fallo(FalloOrden::nuevo(ClaseFallo::Aparato, format!("BusLogic: estado del adaptador {:#x}", otro))),
        }
    }

    fn cosechar(&mut self) {
        for _ in 0..BUZONES {
            let d = (usize::from(BUZONES) + usize::from(self.entrada)) * BUZON;
            let mut m = [0u8; BUZON];
            self.buzones.copiar_de(d, &mut m);
            let codigo = m[7];
            if codigo == 0 {
                break;
            }
            dma::recoger();
            // El código se puede ver antes que el resto.
            self.buzones.copiar_de(d, &mut m);
            self.buzones.escribir::<u8>(d + 7, 0);
            self.entrada = (self.entrada + 1) % BUZONES;
            // El aborto de una que ya había terminado.
            if codigo == ENTRADA_NO_ESTABA {
                continue;
            }
            let ccb = le32(&m, 0);
            let Some(ranura) = (0..=ORDENES).find(|&r| self.ccb_en(r) == ccb) else { continue };
            let Some(pedido) = self.en_vuelo.get_mut(usize::from(ranura)).and_then(Option::take) else { continue };
            let fin = match codigo {
                ENTRADA_ABORTADA => Final::Fallo(FalloOrden::nuevo(ClaseFallo::Cancelada, "se abortó")),
                ENTRADA_NO_VALIDO => Final::Fallo(FalloOrden::nuevo(ClaseFallo::Aparato, "el adaptador no entendió la orden")),
                _ => self.resultado(ranura, m[4], m[5], pedido),
            };
            if ranura == PROPIA {
                self.propia = Some(fin);
            } else {
                self.hechos.push(Hecho { ranura, fin });
            }
        }
    }

    fn atender_causa(&mut self) {
        let causa = self.causa();
        if causa == 0xff {
            self.ausente = true;
            return;
        }
        if causa & VALIDA != 0 {
            if let Err(f) = self.controlar(CONTROL_LIMPIAR) {
                biblioteca::eprintln!("buslogic: {}", f);
            }
            if causa & BUS_REINICIADO != 0 {
                self.reiniciado = true;
            }
        }
        if causa & (VALIDA | LLEGO_BUZON) != 0 {
            self.cosechar();
        }
    }

    fn unidades(&mut self, objetivo: u8) -> Result<Vec<u64>, Fallo> {
        let destino = u64::from(objetivo) << 8;
        let largo = self.datos.largo();
        let cdb = scsi::cdb::listar_luns(largo as u32);
        self.datos.poner_cero(0, largo);
        self.propia = None;
        let tramos = [(self.datos.bus(), largo as u32)];
        self.lanzar(PROPIA, destino, &cdb, &tramos, Sentido::DelAparato).map_err(|f| Fallo::protocolo(f.texto))?;
        let llego = espera::hasta(5_000_000, || {
            self.atender_causa();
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
            // Las unidades viejas no saben REPORT LUNS: tienen la 0.
            Some(Final::Scsi(r)) if r.estado == scsi::estado::REVISAR => Ok(alloc::vec![0]),
            _ => Ok(Vec::new()),
        }
    }
}

impl Adaptador for BusLogic {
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
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la BusLogic no puede tomar la orden"));
        }
        let tramos: Vec<(u64, u32)> = p.tramos.iter().map(|t| (t.bus, t.largo as u32)).collect();
        self.lanzar(p.ranura, p.destino, p.cdb, &tramos, p.direccion)
    }

    fn empujar(&mut self) {}

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        if !self.parado {
            self.atender_causa();
        }
        hechos.append(&mut self.hechos);
    }

    fn atender(&mut self, _numero: u32) {
        if self.parado {
            return;
        }
        self.atender_causa();
        if let Err(f) = self.vectores.confirmar(0) {
            biblioteca::eprintln!("buslogic: {}", f);
        }
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.reiniciado {
            return Err(Fallo::protocolo("alguien reinició el bus SCSI"));
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        let mut hallados = Vec::new();
        for objetivo in 0..DESTINOS {
            for unidad in self.unidades(objetivo)? {
                let Some(corta) = u8::try_from(unidad).ok().filter(|u| *u < 32) else { continue };
                let base = InfoUnidad {
                    transporte: Transporte::Scsi,
                    lugar: Lugar { puerto: 0, objetivo: u32::from(objetivo), unidad: u64::from(corta) },
                    limites: Limites {
                        sectores: 1024,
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
        if self.en_vuelo.get(usize::from(ranura)).is_none_or(Option::is_none) {
            return Ok(());
        }
        self.al_buzon(self.ccb_en(ranura), SALIDA_ABORTAR)
    }

    fn reiniciar_destino(&mut self, _destino: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la BusLogic se reinicia entera"))
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.armar().con("al reiniciar la BusLogic")
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn suspender(&mut self) {
        match self.reiniciar_chip() {
            Ok(()) => self.parado = true,
            Err(f) => biblioteca::eprintln!("buslogic: {}", f),
        }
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
            biblioteca::eprintln!("buslogic: no se apagó el bus maestro: {}", e.nombre());
        }
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!("BusLogic MultiMaster: {} órdenes a la vez, interrupción {}", ORDENES, self.vectores.nombre())
    }
}

impl Drop for BusLogic {
    fn drop(&mut self) {
        self.apagar();
    }
}
