//! Lo que el MT7925 (Wi-Fi 7) hace distinto: su arranque del MAC y las órdenes
//! unificadas de interfaz, estaciones, claves, agregación y búsqueda. El resto
//! del controlador es el mismo que el de los demás.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Banda, Canal, Clave, Evento, Modo};
use mediatek_wifi::mcu::{Orden, leer_evento};
use mediatek_wifi::registros::{Bus, hubo};
use mediatek_wifi::{aire, bytes};

use crate::bus::Transporte;
use crate::chip::Chip;
use crate::estaciones::Agregacion;
use crate::ordenes;
use crate::wifi7_ordenes::{self as w7, evento, id};

/// Las posiciones de la tabla de tasas fijas del chip donde van las legadas.
pub const TABLA_DE_TASAS: u8 = 14;

const MDP_DCR0: u32 = 0x820c_c800;
const MDP_DCR1: u32 = 0x820c_c804;
const MDP_DCR0_DAMSDU_EN: u32 = 1 << 15;
const MDP_DCR0_RX_HDR_TRANS_EN: u32 = 1 << 19;
const MDP_DCR1_MAX_RX_LEN: u32 = 0xfff8;
const WTBL_UPDATE: u32 = 0x820d_4380;
const WTBL_ADM_COUNT_CLEAR: u32 = 1 << 14;
const WTBL_BUSY: u32 = 1 << 31;
const WTBL_ITCR: u32 = 0x820d_43b0;
const WTBL_ITCR_WR: u32 = 1 << 16;
const WTBL_ITCR_EXEC: u32 = 1 << 31;
const WTBL_ITDR0: u32 = 0x820d_43b8;
/// La banda 1 tiene los mismos registros del MAC 64 KiB más arriba.
const BANDA_1: u32 = 0x1_0000;

impl<T: Transporte> Chip<T> {
    pub fn w7_limpiar_fila(&mut self, fila: u16) {
        self.t.escribir(WTBL_UPDATE, u32::from(fila) | WTBL_ADM_COUNT_CLEAR);
        let _ = hubo(&mut self.t, 5_000, WTBL_UPDATE, WTBL_BUSY, 0);
    }

    /// El MAC de las dos bandas y la tabla de tasas fijas.
    pub fn w7_iniciar_mac(&mut self, filas: u16) -> Result<(), Fallo> {
        use crate::regs;
        let t = &mut self.t;
        t.cambiar(MDP_DCR1, MDP_DCR1_MAX_RX_LEN, 1536 << 3);
        // El chip separa las A-MSDU y entrega las tramas como 802.11.
        t.cambiar(MDP_DCR0, MDP_DCR0_RX_HDR_TRANS_EN, MDP_DCR0_DAMSDU_EN);
        for fila in 0..filas {
            self.w7_limpiar_fila(fila);
        }
        let t = &mut self.t;
        for banda in [0, BANDA_1] {
            t.cambiar(regs::TMAC_CTCR0 + banda, regs::CTCR0_REFTIME, 0x3f | regs::CTCR0_DDLMT_EN | regs::CTCR0_DDLMT_VHT_SMPDU_EN);
            t.poner(regs::RMAC_MIB_TIME0 + banda, regs::MIB_RXTIME_EN);
            t.poner(regs::RMAC_MIB_AIRTIME0 + banda, regs::MIB_RXTIME_EN);
            t.poner(regs::MIB_SCR1 + banda, regs::MIB_DUR_EN);
            t.cambiar(regs::DMA_DCR0 + banda, regs::MAX_RX_LEN | regs::DMA_DCR0_G5_EN, 1536 << 3);
            t.cambiar(regs::WTBLOFF_RSCR + banda, regs::RSCR_RCPI_MODE | regs::RSCR_RCPI_PARAM, 3 << 24);
        }
        // Las tasas legadas, para las tramas de gestión y de grupo.
        for posicion in 0..12usize {
            let (modo, indice) = mediatek_wifi::tasas::legada(posicion);
            t.escribir(WTBL_ITDR0, u32::from(modo) << 6 | u32::from(indice));
            t.escribir(WTBL_ITCR, WTBL_ITCR_WR | WTBL_ITCR_EXEC | (u32::from(TABLA_DE_TASAS) + posicion as u32));
        }
        Ok(())
    }

    pub fn w7_canales(&mut self) -> Result<(), Fallo> {
        let (pais, lista) = self.regla_de_canales();
        self.uni(id::CANALES, &w7::canales(pais, &lista))
    }

    /// El BSS entero: conexión, cifrado, tasas, HE y canal.
    pub fn w7_poner_bss(&mut self, indice: usize, activo: bool) -> Result<(), Fallo> {
        let canal = self.canal_de(indice).or_else(|| Canal::de_20(2412));
        let flujos = self.flujos;
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let punto = v.modo == Modo::PuntoAcceso;
        let banda = canal.as_ref().map(|c| c.banda).unwrap_or(Banda::G2);
        // EHT: el punto, si el chip lo da; la estación, si su punto lo da.
        let eht = punto || self.pares.iter().any(|p| p.bss == indice && p.datos.enlaces.first().is_some_and(|e| e.eht.is_some()));
        let cuerpo = w7::bss(&w7::Bss {
            indice: indice as u8,
            omac: v.omac,
            radio: v.radio,
            multi: self.multi_de(indice),
            eht,
            // El de estación nunca se desactiva; el del punto de acceso, sí.
            activo: activo || !punto,
            conectado: activo,
            conexion: if punto { ordenes::CONEXION_DE_PUNTO } else { ordenes::CONEXION_DE_ESTACION },
            mac: v.mld.unwrap_or(v.mac),
            bssid: v.enlace.bssid,
            fila: Self::fila_propia(indice),
            intervalo: v.enlace.intervalo,
            dtim: v.enlace.dtim,
            banda,
            ranura_corta: v.enlace.ranura_corta,
            cifrado: v.cifrado,
            qos: v.enlace.wmm || punto,
            color: v.enlace.color,
            rts_he: v.enlace.rts_he,
            mapa_he: aire::mapa_he(flujos),
            ancho160: canal.as_ref().is_some_and(|c| c.ancho.mhz() >= 160),
            canal,
            flujos,
        });
        self.uni(id::BSS, &cuerpo)?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.bss = activo;
        }
        Ok(())
    }

    /// Con varios enlaces: el índice del primero (el grupo) y el número de este.
    fn multi_de(&self, indice: usize) -> Option<(u8, u8)> {
        let v = self.vifs.get(indice)?.as_ref()?;
        v.mld?;
        let grupo = self.vifs.iter().position(|x| x.as_ref().is_some_and(|x| x.id == v.id && x.mld.is_some()))?;
        Some((grupo as u8, v.enlace_id))
    }

    /// El BSS de una interfaz sin conexión: al ponerla (activo) y al quitarla.
    pub fn w7_bss_suelto(&mut self, indice: usize, activo: bool) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let punto = v.modo == Modo::PuntoAcceso;
        let (mac, propia, omac, radio) = (v.mac, v.mld.unwrap_or(v.mac), v.omac, v.radio);
        let cuerpo = w7::bss(&w7::Bss {
            indice: indice as u8,
            omac,
            radio,
            multi: self.multi_de(indice),
            eht: false,
            activo,
            conectado: false,
            conexion: if punto { ordenes::CONEXION_DE_PUNTO } else { ordenes::CONEXION_DE_ESTACION },
            mac: propia,
            bssid: if punto { mac } else { [0; 6] },
            fila: Self::fila_propia(indice),
            intervalo: 0,
            dtim: 0,
            banda: Banda::G2,
            ranura_corta: true,
            cifrado: 0,
            qos: false,
            color: 0,
            rts_he: 0,
            mapa_he: 0xffff,
            ancho160: false,
            canal: None,
            flujos: self.flujos,
        });
        self.uni(id::BSS, &cuerpo)
    }

    /// Solo cambia de canal el BSS.
    pub fn w7_canal(&mut self, indice: usize, c: &Canal) -> Result<(), Fallo> {
        let flujos = self.flujos;
        self.uni(id::BSS, &w7::bss_canal(indice as u8, c, flujos))
    }

    pub fn w7_edca(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let cuerpo = w7::edca(indice as u8, &v.enlace.edca);
        self.uni(id::EDCA, &cuerpo)
    }

    /// El registro de la estación `n`, con lo que se sabe de ella.
    pub fn w7_estacion(&mut self, n: usize, estado: u8, nueva: bool) -> Result<(), Fallo> {
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let indice = par.bss;
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let ldpc = self.ldpc;
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let punto = v.modo == Modo::PuntoAcceso;
        let Some(enlace) = par.datos.enlaces.first() else {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "una estación sin ningún enlace"));
        };
        // Con varios enlaces: el MLD de la otra y la fila de cada enlace, el de
        // este BSS principal primero.
        let multi = par.datos.multienlace.then(|| {
            let mut enlaces: Vec<(usize, u16)> = self.pares.iter().filter(|p| p.datos.id == par.datos.id).map(|p| (p.bss, p.fila)).collect();
            enlaces.sort_unstable();
            w7::Multi { mld: par.datos.mac, enlaces: enlaces.into_iter().map(|(b, f)| (b as u8, f)).collect() }
        });
        let cuerpo = w7::estacion(&w7::Otra {
            muar: v.omac,
            multi,
            mac: enlace.mac,
            aid: if punto { par.datos.aid } else { v.enlace.aid },
            wmm: par.datos.wmm,
            // Con una estación delante, el tipo es el del otro extremo.
            conexion: if punto { ordenes::CONEXION_DE_ESTACION } else { ordenes::CONEXION_DE_PUNTO },
            estado,
            nueva,
            banda,
            basicas: v.enlace.tasas_basicas,
            ldpc,
            bss: indice as u8,
            fila: par.fila,
            punto_de_acceso: punto,
            enlace,
        });
        self.uni(id::ESTACION, &cuerpo).map_err(|f| f.en("registrar la estación"))
    }

    /// La clave (o su baja) de una fila. `estacion`: la MAC de la otra si es de
    /// pareja; las de grupo van con el BSSID.
    pub fn w7_clave(&mut self, indice: usize, fila: u16, muar: u8, estacion: Option<[u8; 6]>, clave: Option<&Clave>) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let punto = v.modo == Modo::PuntoAcceso;
        let par = estacion.unwrap_or(v.enlace.bssid);
        let mut material = [0u8; 32];
        let mut poner = None;
        if let Some(c) = clave {
            let codigo = w7::codigo_de_cifrado(c.cifrado).ok_or_else(|| Fallo::no_soportado("ese cifrado"))?;
            let n = c.clave.len().min(32);
            material[..n].copy_from_slice(&c.clave[..n]);
            // En TKIP el chip quiere primero el MIC de lo que recibe.
            if codigo == 2 && punto {
                material[16..32].rotate_left(8);
            }
            poner = Some((codigo, &material[..n]));
        }
        let cuerpo = w7::clave(indice as u8, fila, muar, estacion.is_some(), &par, clave.map(|c| c.indice).unwrap_or(0), poner);
        let r = self.uni(id::ESTACION, &cuerpo);
        material.fill(0);
        r
    }

    pub fn w7_agregacion(&mut self, bss: u8, muar: u8, fila: u16, a: &Agregacion) -> Result<(), Fallo> {
        self.uni(id::ESTACION, &w7::agregacion(bss, muar, fila, a))
    }

    /// La baliza del punto de acceso: el firmware pone la cabecera.
    pub fn w7_baliza(&mut self, indice: usize, trama: &[u8], tim: usize) -> Result<(), Fallo> {
        // La cabecera 802.11, la marca de tiempo y el intervalo.
        const CAPACIDADES: usize = 34;
        let cuerpo = trama.get(CAPACIDADES..).filter(|c| c.len() <= 510).ok_or_else(|| Fallo::no_soportado("una baliza de más de 544 bytes"))?;
        let tim = tim.saturating_sub(CAPACIDADES) as u16;
        self.uni(id::BSS, &w7::bss_baliza(indice as u8, cuerpo, tim)).map_err(|f| f.en("poner la baliza"))
    }

    pub fn w7_filtrar(&mut self, marcas: u32) -> Result<(), Fallo> {
        self.uni(id::RADIO, &w7::filtro(marcas))
    }

    pub fn w7_umbral_rts(&mut self, largo: u32) -> Result<(), Fallo> {
        self.uni(id::RADIO, &w7::umbral_rts(largo))
    }

    /// Una tanda de búsqueda; no se espera el acuse, solo el aviso de que terminó.
    pub fn w7_buscar(&mut self, b: &ordenes::Busqueda<'_>) -> Result<(), Fallo> {
        let mut cuerpo = w7::buscar(b);
        // El bit alto de la secuencia dice la radio de la interfaz.
        let radio = self.vifs.get(usize::from(b.bss)).and_then(Option::as_ref).map_or(0, |v| v.radio);
        if let Some(s) = cuerpo.first_mut() {
            *s |= radio << 7;
        }
        self.mcu.mandar(&mut self.t, Orden::Uni(id::BUSQUEDA), &cuerpo)
    }

    pub fn w7_cancelar_busqueda(&mut self, secuencia: u8, bss: u8) -> Result<(), Fallo> {
        self.mcu.mandar(&mut self.t, Orden::Uni(id::BUSQUEDA), &w7::cancelar_busqueda(secuencia, bss))
    }

    pub fn w7_evento(&mut self, p: &[u8]) {
        let Some(e) = leer_evento(mediatek_wifi::mcu::Generacion::Connac3, p) else { return };
        let cuerpo = mediatek_wifi::mcu::Generacion::Connac3.cabecera_evento();
        match e.eid {
            // La concesión del canal pedido: un TLV tras cuatro bytes.
            evento::PERMANECER if bytes::le16(p, cuerpo + 4) == Some(0) => {
                if let Some(x) = &self.permanencia
                    && bytes::byte(p, cuerpo + 8) == Some(x.bss)
                    && bytes::byte(p, cuerpo + 9) == Some(x.ficha)
                {
                    self.eventos.push(Evento::Protegido { interfaz: x.interfaz });
                }
            }
            evento::FIN_BUSQUEDA => self.tanda_terminada(),
            // Se perdieron las balizas del punto.
            evento::SIN_BALIZAS => {
                let v = bytes::byte(p, cuerpo).and_then(|i| self.vifs.get(usize::from(i))).and_then(Option::as_ref);
                if let Some(v) = v
                    && v.bss
                {
                    self.eventos.push(Evento::SinBalizas { interfaz: v.id, enlace: v.enlace_id });
                }
            }
            evento::CAIDA => self.rearrancar = Some(alloc::string::String::from("el firmware volcó su memoria (se cayó)")),
            _ => {}
        }
    }

    /// La orden de quitar la MAC propia, tras el BSS.
    pub fn w7_aparato(&mut self, omac: u8, radio: u8, activo: bool, mac: &[u8; 6]) -> Result<(), Fallo> {
        self.uni(id::APARATO, &w7::aparato(omac, radio, activo, mac))
    }

    /// El MT7927 reparte sus dos radios por banda (MBMC).
    pub fn w7_dos_radios(&mut self) -> Result<(), Fallo> {
        self.uni(id::DOS_RADIOS, &w7::dos_radios())
    }

    /// En el MT7927 la interfaz se muda a la radio de la banda de su canal: hay
    /// que quitar su MAC propia de una y ponerla en la otra. Dice si se mudó.
    pub fn w7_radio_de(&mut self, indice: usize, banda: Banda) -> Result<bool, Fallo> {
        if self.t.chip().0 != 0x7927 {
            return Ok(false);
        }
        let radio = u8::from(banda != Banda::G2);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(false) };
        if v.radio == radio {
            return Ok(false);
        }
        let (omac, antes, mac) = (v.omac, v.radio, v.mac);
        self.w7_aparato(omac, antes, false, &mac)?;
        self.w7_aparato(omac, radio, true, &mac)?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.radio = radio;
        }
        Ok(true)
    }

    /// La fila de la propia interfaz y la baja de una estación.
    pub fn w7_propia(&mut self, indice: usize, punto: bool) -> Result<(), Fallo> {
        self.uni(id::ESTACION, &w7::propia(indice as u8, Self::fila_propia(indice), punto))
    }

    pub fn w7_baja(&mut self, indice: usize, fila: u16) -> Result<(), Fallo> {
        let omac = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.omac).unwrap_or(indice as u8);
        self.uni(id::ESTACION, &w7::baja(indice as u8, omac, fila))
    }

    pub fn w7_pedir_capacidades(&mut self) -> Result<Vec<u8>, Fallo> {
        let r = self.mcu.pedir(&mut self.t, Orden::Uni(id::CHIP), &w7::capacidades(), mediatek_wifi::mcu::PLAZO)?;
        Ok(r.get(mediatek_wifi::mcu::Generacion::Connac3.cabecera_evento()..).unwrap_or(&[]).to_vec())
    }

    pub fn w7_efuse(&mut self) -> Result<(), Fallo> {
        self.mcu.pedir(&mut self.t, Orden::Uni(id::EFUSE), &w7::efuse(), mediatek_wifi::mcu::PLAZO_ARRANQUE).map(|_| ())
    }
}
