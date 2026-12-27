//! La red SAS: dirección de la tarjeta, phys, expansores (por SMP), registro de
//! aparatos en el firmware y las unidades que se presentan.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::espera;
use controlador::familias::almacenamiento::{InfoUnidad, Limites, Lugar, Sentido, Transporte, sabe};
use hba::Hallado;
use hba::util::{be32, le32, pon_bytes, pon32, u8_en};
use scsi::Rarezas;

use crate::adaptador::{AVISO, INTERNA, MAXIMO_TRAMOS, PROPIO_DATOS, PROPIO_SMP, PROPIO_SMP_VUELTA, Pm80xx, msj_sata, msj_ssp, poner_tramo};
use crate::registros::{io, orden, phy};
use crate::sat;

/// Un aparato registrado en el firmware.
pub struct Disp {
    pub id: u32,
    pub sata: bool,
    pub expansor: bool,
    pub puerto: u8,
    /// El phy propio si va directo; el del expansor si no.
    pub phy: u8,
    pub padre: Option<u64>,
    pub velocidad: u8,
    pub luns: Vec<[u8; 8]>,
    pub disco: Option<Box<sat::Disco>>,
    /// Etiquetas NCQ en uso.
    pub etiquetas: u32,
    /// Hay una orden que no admite compañía.
    pub sin_cola: bool,
    pub recuperando: bool,
}

pub struct Unidad {
    pub sas: u64,
    pub lun: [u8; 8],
}

/// Algo encontrado en la red.
#[derive(Clone, Copy)]
struct Visto {
    sata: bool,
    expansor: bool,
    puerto: u8,
    phy: u8,
    padre: Option<u64>,
    velocidad: u8,
}

const MAXIMO_EXPANSORES: usize = 32;
const MAXIMO_APARATOS: usize = 512;

impl Pm80xx {
    /// La dirección SAS de la tarjeta, de su memoria no volátil.
    pub fn leer_direccion(&mut self) -> Result<(), Fallo> {
        let t = self.mpi.tarjeta;
        // (qué memoria, bytes a leer, dónde está la dirección)
        let (memoria, largo, lugar) = match t.aparato {
            0x8081 => (0x04, 4096, Some(0x704)),
            0x0042 => (0x04, 4096, Some(0x010)),
            _ if t.spc => (0xa8 << 16 | 2 << 8, 128, None),
            0x8070 | 0x8072 if t.fabricante == 0x117c => (0x04, 4096, Some(0x010)),
            _ => (0x01, 4096, Some(0x804)),
        };
        let Some(lugar) = lugar else {
            return Err(Fallo::no_soportado("no se sabe dónde guarda este chip su dirección SAS"));
        };
        self.propio.poner_cero(PROPIO_DATOS, largo);
        let bus = self.propio.bus_en(PROPIO_DATOS);
        let mut m = [0u8; 56];
        pon32(&mut m, 0, INTERNA);
        pon32(&mut m, 4, 0x8000_0000 | memoria);
        pon32(&mut m, 44, bus as u32);
        pon32(&mut m, 48, (bus >> 32) as u32);
        pon32(&mut m, 52, largo as u32);
        let r = self.interno(orden::LEER_NVMD, &m, 10_000, "leer la memoria no volátil")?;
        if le32(&r.1, 8) & 0xffff != 0 {
            return Err(Fallo::protocolo(format!("la memoria no volátil contestó {:#x}", le32(&r.1, 8))));
        }
        let mut d = [0u8; 8];
        self.propio.copiar_de(PROPIO_DATOS + lugar, &mut d);
        let d = u64::from_be_bytes(d);
        if d == 0 || d == u64::MAX {
            return Err(Fallo::protocolo("la memoria no volátil no tiene dirección SAS"));
        }
        self.direccion = d;
        Ok(())
    }

    /// La dirección con que cada phy se presenta: una por grupo de cuatro.
    fn direccion_de_phy(&self, n: u8) -> u64 {
        let ultimo = (self.direccion as u8).wrapping_add(4 * (n / 4));
        self.direccion & !0xff | u64::from(ultimo)
    }

    /// Arranca todos los phys y espera a que dejen de llegar novedades.
    pub fn arrancar_phys(&mut self) -> Result<(), Fallo> {
        let velocidades: u32 = if self.mpi.tarjeta.spc { 0x7 << 8 } else { 0xf << 8 };
        for n in 0..self.mpi.tarjeta.phys {
            let mut m = [0u8; 44];
            pon32(&mut m, 0, AVISO);
            // Modo de enlace automático, sin retener el giro.
            pon32(&mut m, 4, 3 << 12 | velocidades | u32::from(n));
            // IDENTIFY propio: aparato final, iniciador SMP, STP y SSP.
            m[8] = 0x10;
            m[10] = 0x0e;
            pon_bytes(&mut m, 20, &self.direccion_de_phy(n).to_be_bytes());
            m[28] = n;
            self.mpi.meter(orden::ARRANCAR_PHY, &m).map_err(|f| Fallo::protocolo(format!("arrancar el phy {}: {}", n, f)))?;
        }
        let inicio = monotonico();
        self.ultimo_suceso = inicio;
        espera::hasta(10_000_000, || {
            self.drenar();
            let ahora = monotonico();
            ahora.saturating_sub(inicio) >= 3_000_000_000 && ahora.saturating_sub(self.ultimo_suceso) >= 1_000_000_000
        });
        Ok(())
    }

    /// Un pedido SMP a un expansor; la respuesta con su cabecera.
    fn smp(&mut self, id: u32, pedido: &[u8], largo_vuelta: usize) -> Result<Vec<u8>, Fallo> {
        self.propio.poner_cero(PROPIO_SMP, 128);
        self.propio.poner_cero(PROPIO_SMP_VUELTA, 128);
        self.propio.copiar_a(PROPIO_SMP, pedido);
        let (ida, vuelta) = (self.propio.bus_en(PROPIO_SMP), self.propio.bus_en(PROPIO_SMP_VUELTA));
        // El de 8 bytes va dentro del mensaje y la respuesta también.
        let directo = pedido.len() == 8;
        let mut m = [0u8; 60];
        pon32(&mut m, 0, INTERNA);
        pon32(&mut m, 4, id);
        let (desde, bytes) = if directo { (ida, pedido.len() - 4) } else { (ida + 4, pedido.len().saturating_sub(8)) };
        if self.mpi.tarjeta.spc {
            pon32(&mut m, 8, 0x3);
            pon32(&mut m, 28, ida as u32);
            pon32(&mut m, 32, (ida >> 32) as u32);
            pon32(&mut m, 36, pedido.len().saturating_sub(4) as u32);
        } else {
            if directo {
                pon32(&mut m, 8, 4 << 16);
                pon_bytes(&mut m, 12, pedido);
            } else {
                pon32(&mut m, 8, 0x3);
                pon_bytes(&mut m, 12, pedido.get(..4).unwrap_or(&[]));
            }
            pon32(&mut m, 28, desde as u32);
            pon32(&mut m, 32, (desde >> 32) as u32);
            pon32(&mut m, 36, bytes as u32);
        }
        pon32(&mut m, 44, vuelta as u32);
        pon32(&mut m, 48, (vuelta >> 32) as u32);
        pon32(&mut m, 52, largo_vuelta.saturating_sub(4) as u32);
        let r = self.interno(orden::SMP, &m, 5_000, "preguntar a un expansor")?;
        let estado = le32(&r.1, 4);
        if estado != io::BIEN && estado != io::FALTAN {
            return Err(Fallo::protocolo(format!("el pedido SMP terminó con estado {:#x}", estado)));
        }
        let largo = largo_vuelta.min(112);
        let mut v = vec![0u8; largo];
        if directo && !self.mpi.tarjeta.spc {
            v.copy_from_slice(r.1.get(12..12 + largo).unwrap_or(&[0; 112][..largo]));
        } else {
            self.propio.copiar_de(PROPIO_SMP_VUELTA, &mut v);
        }
        // Trama de respuesta SMP, misma función, aceptada.
        if u8_en(&v, 0) != 0x41 || u8_en(&v, 1) != u8_en(pedido, 1) || u8_en(&v, 2) != 0 {
            return Err(Fallo::protocolo(format!("el expansor rechazó la función {:#x}: resultado {:#x}", u8_en(pedido, 1), u8_en(&v, 2))));
        }
        Ok(v)
    }

    /// SMP PHY CONTROL: reinicio fuerte de un phy de un expansor.
    pub fn reiniciar_phy_de_expansor(&mut self, expansor: u64, n: u8) -> Result<(), Fallo> {
        let id = self.aparatos.get(&expansor).map(|d| d.id).ok_or_else(|| Fallo::ausente("el expansor"))?;
        let mut p = [0u8; 44];
        p[0] = 0x40;
        p[1] = 0x91;
        p[9] = n;
        p[10] = phy::REINICIO_FUERTE as u8;
        self.smp(id, &p, 8).map(|_| ())
    }

    fn registrar(&mut self, sas: u64, v: Visto) -> Result<u32, Fallo> {
        let spc = self.mpi.tarjeta.spc;
        // 0: SATA tras un expansor; 1: SSP o expansor; 2: SATA directo.
        let clase: u32 = match (v.sata, v.padre) {
            (true, None) => 2,
            (true, Some(_)) => 0,
            (false, _) => 1,
        };
        let phy_local = if v.padre.is_none() { u32::from(v.phy) } else { 0 };
        let velocidad = if v.velocidad == 0 { 8 } else { 8 + v.velocidad.trailing_zeros() };
        let mut m = [0u8; 28];
        pon32(&mut m, 0, INTERNA);
        pon32(&mut m, 4, u32::from(v.puerto) | phy_local << if spc { 4 } else { 8 });
        // Reintentos, velocidad y clase.
        pon32(&mut m, 8, 1 | (velocidad & 0x0f) << 24 | clase << 28);
        // Tiempo de pérdida del nexo, en ms.
        pon32(&mut m, 12, 2000);
        pon_bytes(&mut m, 16, &sas.to_be_bytes());
        let codigo = self.mpi.codigo_registrar();
        let r = self.interno(codigo, &m, 5_000, "registrar un aparato")?;
        let estado = le32(&r.1, 4);
        // 2: ya estaba registrado.
        if estado != 0 && estado != 2 {
            return Err(Fallo::protocolo(format!("el firmware no registró {:016x}: estado {:#x}", sas, estado)));
        }
        Ok(le32(&r.1, 8))
    }

    fn borrar(&mut self, sas: u64) {
        // Lo que tenga dentro vuelve antes de soltar el aparato.
        if self.tiene_dentro(sas)
            && let Err(f) = self.abortar_todo(sas)
        {
            self.anotar(format!("borrar {:016x}: {}", sas, f));
        }
        if let Some(d) = self.aparatos.remove(&sas) {
            let mut m = [0u8; 8];
            pon32(&mut m, 0, AVISO);
            pon32(&mut m, 4, d.id);
            let _ = self.mpi.meter(orden::BORRAR_APARATO, &m);
        }
    }

    fn anotar(&self, texto: String) {
        controlador::modulo::Diario::nuevo("pm80xx").avisar(texto);
    }

    fn identificar(&mut self, id: u32) -> Result<sat::Disco, Fallo> {
        let fis = ata::identificar::fis_sin_datos(0xec);
        let mut m = msj_sata(INTERNA, id, 512, Sentido::DelAparato, sat::Modo::Pio, false, &fis);
        poner_tramo(&mut m, self.propio.bus_en(PROPIO_DATOS), 512);
        self.propio.poner_cero(PROPIO_DATOS, 512);
        let r = self.es_interna(orden::SATA, orden::SATA_ABORTAR, id, &m, "identificar un disco SATA")?;
        let estado = le32(&r.1, 4);
        if estado != io::BIEN && estado != io::FALTAN {
            return Err(Fallo::protocolo(format!("IDENTIFY terminó con estado {:#x}", estado)));
        }
        let mut datos = vec![0u8; 512];
        self.propio.copiar_de(PROPIO_DATOS, &mut datos);
        sat::Disco::de(&datos).ok_or_else(|| Fallo::no_soportado("el aparato SATA no contesta IDENTIFY DEVICE de un disco (ATAPI no se maneja)"))
    }

    /// REPORT LUNS; sin respuesta útil, se supone la 0.
    fn listar_luns(&mut self, id: u32) -> Result<Vec<[u8; 8]>, Fallo> {
        const BYTES: usize = 2048;
        let mut cdb = [0u8; 12];
        cdb[0] = 0xa0;
        cdb[6..10].copy_from_slice(&(BYTES as u32).to_be_bytes());
        // Las primeras órdenes tras encender contestan «atención de unidad».
        for _ in 0..3 {
            let mut m = msj_ssp(INTERNA, id, BYTES as u32, Sentido::DelAparato, &[0; 8], &cdb);
            poner_tramo(&mut m, self.propio.bus_en(PROPIO_DATOS), BYTES as u32);
            self.propio.poner_cero(PROPIO_DATOS, BYTES);
            let r = self.es_interna(orden::SSP_ES, orden::SSP_ABORTAR, id, &m, "listar las unidades de un aparato")?;
            let (estado, param) = (le32(&r.1, 4), le32(&r.1, 8));
            if estado == io::FALTAN || estado == io::BIEN && param == 0 {
                let mut b = vec![0u8; BYTES];
                self.propio.copiar_de(PROPIO_DATOS, &mut b);
                let fin = (8 + be32(&b, 0) as usize).min(BYTES);
                let luns: Vec<[u8; 8]> = b.get(8..fin).unwrap_or(&[]).chunks_exact(8).filter_map(|c| c.try_into().ok()).collect();
                return Ok(if luns.is_empty() { vec![[0; 8]] } else { luns });
            }
        }
        Ok(vec![[0; 8]])
    }

    /// Recorre la red y devuelve lo que hay.
    pub fn explorar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        self.drenar();
        let propias: Vec<u64> = (0..self.mpi.tarjeta.phys).map(|n| self.direccion_de_phy(n)).collect();
        let mut vistos: BTreeMap<u64, Visto> = BTreeMap::new();
        let mut caidos: Vec<u8> = Vec::new();
        for n in 0..self.mpi.tarjeta.phys {
            let Some(p) = self.phys.get_mut(usize::from(n)) else { break };
            if core::mem::take(&mut p.cayo) {
                caidos.push(n);
            }
            // Varios phys a la misma dirección son un puerto ancho.
            if p.arriba && p.direccion != 0 {
                vistos.entry(p.direccion).or_insert(Visto {
                    sata: p.sata,
                    expansor: matches!(p.tipo, 2 | 3),
                    puerto: p.puerto,
                    phy: n,
                    padre: None,
                    velocidad: p.velocidad,
                });
            }
        }
        // Lo directo cuyo phy cayó se olvida y se vuelve a mirar.
        let viejos: Vec<u64> = self.aparatos.iter().filter(|(_, d)| d.padre.is_none() && caidos.contains(&d.phy)).map(|(&s, _)| s).collect();
        for sas in viejos {
            self.borrar(sas);
        }

        let mut expansores: Vec<u64> = vistos.iter().filter(|(_, v)| v.expansor).map(|(&s, _)| s).collect();
        let mut i = 0;
        while let Some(&ex) = expansores.get(i) {
            i += 1;
            let Some(v) = vistos.get(&ex).copied() else { continue };
            if let Err(f) = self.recorrer(ex, v, &propias, &mut vistos, &mut expansores) {
                self.anotar(format!("expansor {:016x}: {}", ex, f));
            }
        }

        // Lo que ya no está o cambió de lugar.
        let idos: Vec<u64> = self
            .aparatos
            .iter()
            .filter(|(s, d)| vistos.get(*s).is_none_or(|v| v.sata != d.sata || v.padre != d.padre || v.puerto != d.puerto || v.phy != d.phy))
            .map(|(&s, _)| s)
            .collect();
        for sas in idos {
            self.borrar(sas);
        }

        for (&sas, &v) in &vistos {
            self.asegurar(sas, v);
        }

        let mut hallados = Vec::new();
        self.unidades.clear();
        let lista: Vec<(u64, [u8; 8])> = self.aparatos.iter().filter(|(_, d)| !d.expansor).flat_map(|(&s, d)| d.luns.iter().map(move |&l| (s, l))).collect();
        for (sas, lun) in lista {
            let siguiente = self.claves.len() as u64 + 1;
            let clave = *self.claves.entry((sas, u64::from_be_bytes(lun))).or_insert(siguiente);
            let Some(d) = self.aparatos.get(&sas) else { continue };
            if d.sata && d.disco.is_none() {
                continue;
            }
            let (sectores, profundidad) = d.disco.as_ref().map_or((2048, self.ranuras_de_datos()), |x| (x.maximo_sectores().min(2048), x.profundidad()));
            let base = InfoUnidad {
                transporte: if d.sata { Transporte::Sata } else { Transporte::Sas },
                lugar: Lugar { puerto: u32::from(d.puerto), objetivo: u32::from(d.phy), unidad: u64::from_be_bytes(lun) },
                limites: Limites { sectores, tramos: MAXIMO_TRAMOS as u32, bytes_tramo: 1 << 20, alineacion: 4, frontera: 1 << 32, sin_huecos: 0, profundidad },
                sabe: sabe::COLA | sabe::ENCHUFABLE,
                velocidad: match d.velocidad {
                    1 => 1500,
                    2 => 3000,
                    4 => 6000,
                    8 => 12000,
                    _ => 0,
                },
                ..InfoUnidad::default()
            };
            self.unidades.insert(clave, Unidad { sas, lun });
            hallados.push(Hallado { clave, base, rarezas: Rarezas::default(), estado: 0 });
        }
        Ok(hallados)
    }

    fn ranuras_de_datos(&self) -> u32 {
        u32::from(hba::Adaptador::ranuras(self)) - 1
    }

    /// Pregunta a un expansor qué hay en cada phy.
    fn recorrer(&mut self, ex: u64, v: Visto, propias: &[u64], vistos: &mut BTreeMap<u64, Visto>, expansores: &mut Vec<u64>) -> Result<(), Fallo> {
        self.asegurar(ex, v);
        let id = self.aparatos.get(&ex).map(|d| d.id).ok_or_else(|| Fallo::protocolo("no se pudo registrar el expansor"))?;
        // REPORT GENERAL: cuántos phys tiene (byte 9).
        let general = self.smp(id, &[0x40, 0x00, 0, 0, 0, 0, 0, 0], 32)?;
        for n in 0..u8_en(&general, 9).min(128) {
            let mut p = [0u8; 16];
            p[0] = 0x40;
            p[1] = 0x10;
            p[9] = n;
            // Un phy vacío puede contestar con un resultado distinto de cero.
            let Ok(r) = self.smp(id, &p, 56) else { continue };
            let tipo = u8_en(&r, 12) >> 4 & 0x7;
            if tipo == 0 {
                continue;
            }
            let mut d = [0u8; 8];
            d.copy_from_slice(r.get(24..32).unwrap_or(&[0; 8]));
            let sas = u64::from_be_bytes(d);
            // Hacia arriba: la tarjeta o el expansor del que se vino.
            if sas == 0 || propias.contains(&sas) || v.padre == Some(sas) || sas == ex || vistos.contains_key(&sas) || vistos.len() >= MAXIMO_APARATOS {
                continue;
            }
            // Protocolos: SATA 1, SMP 2, STP 4, SSP 8.
            let protocolos = u8_en(&r, 15) & 0x0f;
            let expansor = matches!(tipo, 2 | 3);
            let sata = !expansor && protocolos & 0x08 == 0 && protocolos & 0x05 != 0;
            let velocidad = match u8_en(&r, 13) & 0x0f {
                c @ 8..=11 => 1 << (c - 8),
                _ => 0,
            };
            vistos.insert(sas, Visto { sata, expansor, puerto: v.puerto, phy: n, padre: Some(ex), velocidad });
            if expansor && expansores.len() < MAXIMO_EXPANSORES {
                expansores.push(sas);
            }
        }
        Ok(())
    }

    /// Registra lo que falte y averigua qué es.
    fn asegurar(&mut self, sas: u64, v: Visto) {
        if !self.aparatos.contains_key(&sas) {
            match self.registrar(sas, v) {
                Ok(id) => {
                    let d = Disp {
                        id,
                        sata: v.sata,
                        expansor: v.expansor,
                        puerto: v.puerto,
                        phy: v.phy,
                        padre: v.padre,
                        velocidad: v.velocidad,
                        luns: Vec::new(),
                        disco: None,
                        etiquetas: 0,
                        sin_cola: false,
                        recuperando: false,
                    };
                    self.aparatos.insert(sas, d);
                }
                Err(f) => {
                    self.anotar(format!("{}", f));
                    return;
                }
            }
        }
        let Some(d) = self.aparatos.get(&sas) else { return };
        let (id, sata) = (d.id, d.sata);
        if d.expansor || !d.luns.is_empty() {
            return;
        }
        let r = if sata {
            self.identificar(id).map(|disco| (vec![[0; 8]], Some(Box::new(disco))))
        } else {
            self.listar_luns(id).map(|l| (l, None))
        };
        match r {
            Ok((luns, disco)) => {
                if let Some(d) = self.aparatos.get_mut(&sas) {
                    d.luns = luns;
                    d.disco = disco;
                }
            }
            Err(f) => self.anotar(format!("aparato {:016x}: {}", sas, f)),
        }
    }
}
