//! Lo que el servicio de Wi-Fi le pide al chip, traducido a sus órdenes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Cifrado,
    Acceso, AccionBa, Ahorro, Baliza, Banda, Buscar, Canal, Capacidades, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Filtro, Formato, Interfaz, Mac, MedidasEstacion, Modo, Novedades, Region, TASAS_LEGADAS, Tasa, UsoClave, cambio,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};
use mediatek_wifi::junta;
use mediatek_wifi::connac::{self, COLA_BALIZA, COLA_GESTION};
use mediatek_wifi::connac3;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::{aire, tasas, trama};

use crate::bus::Transporte;
use crate::chip::{Chip, ESTACIONES, Par, Permanencia, Vif, ahora};
use crate::estaciones::{self, Agregacion, Otra, Propia};
use crate::ordenes::{self, id};

/// Lo más que se deja juntar en un A-MSDU: lo que cabe en un envío.
const JUNTA: u16 = 7935;

/// Largo máximo de la baliza que guarda el firmware, con su descriptor.
const BALIZA_MAXIMA: usize = 512;

fn ausente_de_interfaz(id: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no está puesta", id))
}

impl<T: Transporte> Chip<T> {
    fn vif(&self, interfaz: u8) -> Result<usize, Fallo> {
        self.indice(interfaz).ok_or_else(|| ausente_de_interfaz(interfaz))
    }

    /// La interfaz del chip de un enlace; sin varios enlaces, la de la interfaz.
    fn vif_de(&self, interfaz: u8, enlace: u8) -> Result<usize, Fallo> {
        self.vifs
            .iter()
            .position(|v| v.as_ref().is_some_and(|v| v.id == interfaz && (v.mld.is_none() || v.enlace_id == enlace)))
            .ok_or_else(|| ausente_de_interfaz(interfaz))
    }

    fn de_varios(&self, interfaz: u8) -> Option<Interfaz> {
        self.varias.filter(|v| v.id == interfaz)
    }

    /// Pone en el chip una interfaz (o un enlace de una) y devuelve su índice.
    fn nueva_vif(&mut self, id_servicio: u8, modo: Modo, mac: Mac, mld: Option<(Mac, u8)>) -> Result<usize, Fallo> {
        let Some(indice) = self.vifs.iter().position(Option::is_none) else {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan interfaces en el chip"));
        };
        // Los enlaces de una conexión de varios comparten la MAC propia 0.
        let omac = if mld.is_some() { 0 } else { indice as u8 };
        if self.siete {
            self.w7_aparato(omac, 0, true, &mac)?;
        } else {
            self.uni(id::UNI_APARATO, &ordenes::aparato(omac, true, &mac))?;
        }
        let mut enlace = Enlace { mac, ..Enlace::default() };
        if modo == Modo::PuntoAcceso {
            enlace.bssid = mac;
        }
        let enlace_id = mld.map_or(0, |m| m.1);
        self.vifs[indice] = Some(Vif {
            id: id_servicio,
            modo,
            mac,
            enlace,
            contexto: None,
            bss: false,
            baliza: None,
            cifrado: 0,
            tim: [0; 251],
            wep: false,
            omac,
            radio: 0,
            mld: mld.map(|m| m.0),
            enlace_id,
        });
        if self.siete {
            self.w7_bss_suelto(indice, true)?;
        } else {
            let cuerpo = ordenes::bss(&ordenes::Bss {
                indice: indice as u8,
                activo: true,
                conexion: if modo == Modo::Estacion { ordenes::CONEXION_DE_ESTACION } else { ordenes::CONEXION_DE_PUNTO },
                estado: 1,
                fila: Self::fila_propia(indice),
                ..ordenes::Bss::default()
            });
            self.uni(id::UNI_BSS, &cuerpo)?;
        }
        self.limpiar_fila(Self::fila_propia(indice));
        Ok(indice)
    }

    /// La interfaz de un enlace nuevo, con el canal que ya se le hubiera ligado.
    fn nacer_enlace(&mut self, i: Interfaz, enlace: &Enlace) -> Result<usize, Fallo> {
        let n = self.nueva_vif(i.id, i.modo, enlace.mac, Some((i.mac, enlace.id)))?;
        let contexto = self.esperan.iter().find(|e| e.0 == enlace.id).map(|e| e.1);
        self.esperan.retain(|e| e.0 != enlace.id);
        if let Some(v) = self.vifs[n].as_mut() {
            v.contexto = contexto;
        }
        if let Some(c) = self.canal_de(n)
            && self.siete
        {
            self.w7_radio_de(n, c.banda)?;
        }
        Ok(n)
    }

    fn listo(&self) -> Result<(), Fallo> {
        if let Some(p) = &self.perdido {
            return Err(Fallo::nuevo(Causa::Ausente, p.clone()));
        }
        if self.suspendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está dormido"));
        }
        Ok(())
    }

    /// Lo de la interfaz que entra en los registros de sus estaciones.
    fn propia_de(&self, indice: usize) -> Result<Propia, Fallo> {
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let v = self.vifs.get(indice).and_then(Option::as_ref).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay esa interfaz"))?;
        Ok(Propia {
            indice: indice as u8,
            punto_de_acceso: v.modo == Modo::PuntoAcceso,
            bssid: v.enlace.bssid,
            aid: v.enlace.aid,
            banda,
            basicas: v.enlace.tasas_basicas,
            ldpc: self.ldpc,
        })
    }

    /// Pone o quita el BSS en el firmware: conexión, HE y canal.
    fn poner_bss(&mut self, indice: usize, activo: bool) -> Result<(), Fallo> {
        if self.siete {
            return self.w7_poner_bss(indice, activo);
        }
        let Some(canal) = self.canal_de(indice).or_else(|| Canal::de_20(2412)) else { return Ok(()) };
        let flujos = self.flujos;
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let punto = v.modo == Modo::PuntoAcceso;
        // Bits: A, B, G, GN, AN, AC, AX 2,4 y AX 5; los de 6 GHz van aparte.
        let modos: u8 = match canal.banda {
            Banda::G2 => 1 << 1 | 1 << 2 | 1 << 3 | 1 << 6,
            Banda::G5 | Banda::G6 => 1 | 1 << 4 | 1 << 5 | 1 << 7,
        };
        let cuerpo = ordenes::bss(&ordenes::Bss {
            indice: indice as u8,
            // El de estación nunca se desactiva; el del punto de acceso, sí.
            activo: activo || !punto,
            conexion: if punto { ordenes::CONEXION_DE_PUNTO } else { ordenes::CONEXION_DE_ESTACION },
            estado: u8::from(!activo),
            bssid: v.enlace.bssid,
            fila: Self::fila_propia(indice),
            intervalo: v.enlace.intervalo,
            dtim: v.enlace.dtim,
            modos,
            tipos_phy: u16::from(estaciones::tipos_phy(canal.banda, true, true, true)),
            modo_6ghz: u8::from(canal.banda == Banda::G6),
            qos: Some(v.enlace.wmm || punto),
        });
        let (color, rts) = (v.enlace.color, v.enlace.rts_he);
        self.uni(id::UNI_BSS, &cuerpo)?;
        let ancho160 = canal.ancho.mhz() >= 160;
        let he = ordenes::bss_he(indice as u8, aire::mapa_he(flujos), ancho160, if activo { color } else { 0 }, rts);
        self.uni(id::UNI_BSS, &he)?;
        self.uni(id::UNI_BSS, &ordenes::bss_canal(indice as u8, &canal, flujos))?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.bss = activo;
        }
        Ok(())
    }

    fn poner_edca(&mut self, indice: usize) -> Result<(), Fallo> {
        if self.siete {
            return self.w7_edca(indice);
        }
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let cuerpo = ordenes::edca(indice as u8, v.enlace.wmm, &v.enlace.edca);
        self.ce(id::CE_EDCA, &cuerpo)
    }

    /// Pone o actualiza el par de una estación en una interfaz del chip.
    fn par_de(&mut self, indice: usize, e: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        let punto = self.vifs[indice].as_ref().is_some_and(|v| v.modo == Modo::PuntoAcceso);
        let Some(n) = self.pares.iter().position(|p| p.datos.id == e.id && p.bss == indice) else {
            let Some(fila) = (0..ESTACIONES).find(|f| self.pares.iter().all(|p| p.fila != *f)) else {
                return Err(Fallo::nuevo(Causa::Lleno, "la tabla de estaciones del chip está llena"));
            };
            self.limpiar_fila(fila);
            self.eventos.push(junta::inicial(e.id, JUNTA));
            self.avisarse();
            self.pares.push(Par {
                junta: 0,
                bss: indice,
                fila,
                datos: e.clone(),
                estado,
                senal: 0,
                tasa_rx: None,
                tasa_tx: None,
                ultima: ahora(),
                reintentos: 0,
                fallidas: 0,
                secuencia: [0; 8],
            });
            let n = self.pares.len() - 1;
            let r = self.mandar_estacion(n, true);
            if r.is_err() {
                self.pares.pop();
            }
            return r;
        };
        let Some(p) = self.pares.get_mut(n) else { return Ok(()) };
        let (antes, cambiada) = (p.estado, p.datos != *e);
        p.datos = e.clone();
        p.estado = estado;
        let fila = p.fila;
        if antes < EstadoEstacion::Asociada && estado >= EstadoEstacion::Asociada {
            if !punto {
                self.poner_bss(indice, true)?;
            }
            self.limpiar_fila(fila);
            self.mandar_estacion(n, false)?;
        } else if cambiada || (estado < antes) {
            self.mandar_estacion(n, false)?;
        }
        // Ya no hace falta retener el canal de la unión.
        if estado == EstadoEstacion::Autorizada && !punto && self.permanencia.as_ref().is_some_and(|p| usize::from(p.bss) == indice) {
            self.dejar_de_permanecer();
            self.quedan_novedades();
        }
        Ok(())
    }

    /// Manda el registro de una estación con lo que se sabe de ella.
    fn mandar_estacion(&mut self, n: usize, nueva: bool) -> Result<(), Fallo> {
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let indice = par.bss;
        let propia = self.propia_de(indice)?;
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let Some(enlace) = par.datos.enlaces.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "una estación sin ningún enlace"));
        };
        let estado = match par.estado {
            EstadoEstacion::Nueva => 0,
            EstadoEstacion::Autenticada => 1,
            EstadoEstacion::Asociada | EstadoEstacion::Autorizada => 2,
        };
        if self.siete {
            return self.w7_estacion(n, estado, nueva);
        }
        let otra = Otra { fila: par.fila, mac: enlace.mac, aid: par.datos.aid, wmm: par.datos.wmm, enlace, senal: par.senal };
        let cuerpo = estaciones::estacion(&propia, &otra, estado, nueva);
        self.uni(id::UNI_ESTACION, &cuerpo).map_err(|f| f.en("registrar la estación"))
    }

    /// La MAC de enlace de una estación en una interfaz del chip.
    fn mac_de_par(&self, estacion: u16, n: usize) -> Option<Mac> {
        let p = self.pares.iter().find(|p| p.datos.id == estacion && p.bss == n)?;
        Some(p.datos.enlaces.first().map(|e| e.mac).unwrap_or(p.datos.mac))
    }

    /// Instala una clave en una fila de la interfaz `n`.
    fn instalar(&mut self, n: usize, fila: u16, estacion: Option<u16>, c: &Clave) -> Result<(), Fallo> {
        let Some((punto, omac)) = self.vifs[n].as_ref().map(|v| (v.modo == Modo::PuntoAcceso, v.omac)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay esa interfaz"));
        };
        let muar = if estacion.is_some() { omac } else { 0xe };
        if self.siete {
            // La primera clave dice al BSS con qué se cifra.
            let codigo = crate::wifi7_ordenes::codigo_de_cifrado(c.cifrado).unwrap_or(0);
            if let Some(v) = self.vifs[n].as_mut()
                && v.cifrado == 0
            {
                v.cifrado = codigo;
                if v.bss {
                    self.w7_poner_bss(n, true)?;
                }
            }
            let mac = estacion.and_then(|e| self.mac_de_par(e, n));
            return self.w7_clave(n, fila, muar, mac, Some(c)).map_err(|f| f.en("instalar la clave"));
        }
        let cuerpo = estaciones::clave(n as u8, fila, muar, Some(c), punto).ok_or_else(|| Fallo::no_soportado("ese cifrado"))?;
        self.uni(id::UNI_ESTACION, &cuerpo).map_err(|f| f.en("instalar la clave"))
    }

    /// La baliza del punto de acceso, con su TIM, al firmware.
    fn mandar_baliza(&mut self, indice: usize) -> Result<(), Fallo> {
        let fila = Self::fila_propia(indice);
        let flujos = self.flujos;
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let mut trama = b.cabeza.clone();
        let posicion_tim = trama.len();
        // Elemento TIM: cuenta y periodo de DTIM, y el mapa de quién tiene tramas.
        let primero = v.tim.iter().position(|x| *x != 0).map(|p| p & !1).unwrap_or(0);
        let ultimo = v.tim.iter().rposition(|x| *x != 0).unwrap_or(primero).max(primero);
        let mapa = v.tim.get(primero..=ultimo).unwrap_or(&[0]);
        trama.extend_from_slice(&[5, (mapa.len() + 3) as u8, 0, b.dtim.max(1), primero as u8]);
        trama.extend_from_slice(mapa);
        trama.extend_from_slice(&b.cola);
        if self.siete {
            return self.w7_baliza(indice, &trama, posicion_tim);
        }
        let (modo, tasa) = tasas::legada(tasas::mas_baja(v.enlace.tasas_basicas, banda != Banda::G2));
        let envio = connac::Envio {
            wcid: fila,
            omac: indice as u8,
            banda: 0,
            cola: COLA_BALIZA,
            usb: false,
            protegida: false,
            bip: false,
            sin_acuse: true,
            tasa: Some(u16::from(modo) << 6 | u16::from(tasa)),
            antenas: (1u8 << flujos.min(7)) - 1,
            marca: 0,
            numerada: false,
        };
        let d = connac::txd(&envio, &trama).ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        let mut paquete = Vec::with_capacity(32 + trama.len());
        for (i, palabra) in d.iter().take(8).enumerate() {
            // Formato de paquete «para el firmware».
            let p = if i == 0 { *palabra | 3 << 23 } else { *palabra };
            paquete.extend_from_slice(&p.to_le_bytes());
        }
        paquete.extend_from_slice(&trama);
        if paquete.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza de más de 480 bytes"));
        }
        let cuerpo = ordenes::bss_baliza(indice as u8, &paquete, (32 + posicion_tim) as u16);
        self.uni(id::UNI_BSS, &cuerpo).map_err(|f| f.en("poner la baliza"))
    }

    /// Quita una estación del firmware.
    fn soltar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        if n >= self.pares.len() {
            return Ok(());
        }
        let par = self.pares.remove(n);
        let indice = par.bss;
        if self.permanencia.as_ref().is_some_and(|p| usize::from(p.bss) == indice) {
            self.dejar_de_permanecer();
        }
        let propia = self.propia_de(indice)?;
        let mac = par.datos.enlaces.first().map(|e| e.mac).unwrap_or(par.datos.mac);
        let r = if self.siete {
            self.w7_baja(indice, par.fila)
        } else {
            self.uni(id::UNI_ESTACION, &estaciones::baja(&propia, par.fila, mac))
        };
        self.limpiar_fila(par.fila);
        let quedan = self.pares.iter().any(|x| x.bss == indice);
        if !propia.punto_de_acceso && !quedan {
            self.poner_bss(indice, false)?;
        }
        r
    }

    fn quitar_vif(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (id_servicio, modo, mac, bss, omac, radio) = (v.id, v.modo, v.mac, v.bss, v.omac, v.radio);
        while let Some(n) = self.pares.iter().position(|p| p.bss == indice) {
            if let Err(f) = self.soltar_estacion(n) {
                self.diario.avisar(format!("quitar una estación: {}", f));
            }
        }
        if self.busqueda.as_ref().is_some_and(|b| b.interfaz == id_servicio) {
            self.detener_busqueda(true);
        }
        if self.permanencia.as_ref().is_some_and(|p| p.interfaz == id_servicio) {
            self.dejar_de_permanecer();
        }
        if modo == Modo::Monitor {
            self.uni(id::UNI_FISGON, &ordenes::fisgon(false))?;
        } else if bss {
            self.poner_bss(indice, false)?;
        }
        if self.siete {
            self.w7_bss_suelto(indice, false)?;
            self.w7_aparato(omac, radio, false, &mac)?;
            self.vifs[indice] = None;
            return Ok(());
        }
        // Primero el BSS y después la MAC propia.
        let cuerpo = ordenes::bss(&ordenes::Bss {
            indice: indice as u8,
            conexion: if modo == Modo::Estacion { ordenes::CONEXION_DE_ESTACION } else { ordenes::CONEXION_DE_PUNTO },
            estado: 1,
            fila: Self::fila_propia(indice),
            ..ordenes::Bss::default()
        });
        self.uni(id::UNI_BSS, &cuerpo)?;
        self.uni(id::UNI_APARATO, &ordenes::aparato(omac, false, &mac))?;
        self.vifs[indice] = None;
        Ok(())
    }

    /// Reprograma lo que depende del canal de una interfaz.
    fn aplicar_canal(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(canal) = self.canal_de(indice) else { return Ok(()) };
        let flujos = self.flujos;
        let mudada = self.siete && self.w7_radio_de(indice, canal.banda)?;
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        if v.modo == Modo::Monitor {
            let mut cuerpo = ordenes::fisgon_en(&canal, true);
            if let Some(radio) = cuerpo.first_mut() {
                *radio = v.radio;
            }
            self.uni(id::UNI_FISGON, &cuerpo)?;
        } else if v.bss {
            if mudada {
                self.w7_poner_bss(indice, true)?;
            } else if self.siete {
                self.w7_canal(indice, &canal)?;
            } else {
                self.uni(id::UNI_BSS, &ordenes::bss_canal(indice as u8, &canal, flujos))?;
            }
        }
        Ok(())
    }

    /// La tasa fija de una trama de gestión o de grupo.
    fn tasa_fija(&self, indice: usize, pedida: Option<&Tasa>) -> u16 {
        let banda = self.canal_de(indice).map(|c| c.banda).unwrap_or(Banda::G2);
        let basicas = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.enlace.tasas_basicas).unwrap_or(0);
        let posicion = match pedida {
            Some(Tasa::Legado { x100k, .. }) => TASAS_LEGADAS.iter().position(|t| t == x100k),
            _ => None,
        };
        let posicion = posicion.unwrap_or_else(|| tasas::mas_baja(basicas, banda != Banda::G2));
        // El MT7925 las toma de la tabla que se le llenó al arrancar.
        if self.siete {
            return u16::from(crate::wifi7::TABLA_DE_TASAS) + posicion.min(11) as u16;
        }
        let (modo, indice_tasa) = tasas::legada(posicion);
        u16::from(modo) << 6 | u16::from(indice_tasa)
    }

    /// La trama con las direcciones del enlace en lugar de las de los MLD.
    fn al_enlace(&self, indice: usize, par: Option<usize>, datos: &[u8]) -> Option<Vec<u8>> {
        let v = self.vifs.get(indice)?.as_ref()?;
        let propia = v.mld?;
        let p = self.pares.get(par?)?;
        Some(trama::al_enlace(datos, (propia, v.mac), (p.datos.mac, p.datos.enlaces.first()?.mac)))
    }

    fn transmitir_trama(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.perdido.is_some() {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendida || !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 || (envio.fuera_de_canal.is_some() && self.permanencia.is_none()) {
            return Err(ErrorTx::NoSoportado);
        }
        // Sin enlace dicho, por el primero puesto.
        let indice = match envio.enlace.filter(|_| self.de_varios(envio.interfaz).is_some()) {
            Some(e) => self.vif_de(envio.interfaz, e).ok(),
            None => self.indice(envio.interfaz),
        };
        let indice = indice.ok_or(ErrorTx::Desconocida)?;
        let c = trama::Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
        let (gestion, grupo, secuencia) = (c.es_gestion(), trama::es_grupo(&c.direccion1()), c.secuencia());
        let tid = envio.tid.or_else(|| c.tid());
        let par = match envio.estacion {
            Some(n) => Some(
                self.pares
                    .iter()
                    .position(|p| p.datos.id == n && p.bss == indice)
                    .or_else(|| self.pares.iter().position(|p| p.datos.id == n))
                    .ok_or(ErrorTx::Desconocida)?,
            ),
            None => None,
        };
        // Con la clave de grupo va por la fila de la interfaz.
        let de_grupo = matches!(envio.clave, Some((_, false)));
        let fila = match par.and_then(|n| self.pares.get(n)) {
            Some(p) if !de_grupo || self.vifs[indice].as_ref().is_some_and(|v| v.wep) => p.fila,
            _ => Self::fila_propia(indice),
        };
        let tasa = (gestion || grupo || !c.es_datos()).then(|| self.tasa_fija(indice, envio.tasas.first().map(|i| &i.tasa)));
        let marca = self.marcar(envio.marca, envio.estacion);
        let acceso = if gestion { Acceso::Voz } else { envio.acceso };
        let conexion = connac::Envio {
            wcid: fila,
            omac: self.vifs[indice].as_ref().map_or(0, |v| v.omac),
            banda: 0,
            cola: if gestion { COLA_GESTION } else { Self::cola(indice, envio.acceso) },
            usb: self.t.es_usb(),
            protegida: envio.clave.is_some(),
            bip: false,
            sin_acuse: envio.sin_acuse,
            tasa,
            antenas: (1u8 << self.flujos.min(7)) - 1,
            marca,
            numerada: true,
        };
        let armar = if self.siete { connac3::txd } else { connac::txd };
        // Con varios enlaces, las direcciones de los MLD se cambian por las del
        // enlace por el que sale.
        let traducida = self.al_enlace(indice, par, envio.datos);
        let datos = traducida.as_deref().unwrap_or(envio.datos);
        let d = armar(&conexion, datos).ok_or(ErrorTx::Medida)?;
        self.t.transmitir(&d, datos, acceso)?;
        if !gestion
            && let (Some(n), Some(t)) = (par, tid)
            && let Some(p) = self.pares.get_mut(n)
        {
            p.secuencia[usize::from(t & 7)] = secuencia >> 4;
        }
        self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
        self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(envio.datos.len() as u64);
        Ok(())
    }
}

impl<T: Transporte> Comun for Chip<T> {
    fn describir(&self) -> String {
        format!("MediaTek MT{:04x} ({})", self.t.chip().0, self.t.bus())
    }

    fn diario(&self) -> Vec<String> {
        let mut v = self.diario.lineas().to_vec();
        v.push(self.t.resumen());
        if let Some(p) = &self.perdido {
            v.push(format!("apagado: {}", p));
        }
        v
    }

    fn ausente(&self) -> bool {
        Bus::ausente(&self.t)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.detener_busqueda(false);
        self.dejar_de_permanecer();
        // El MT7925 no tiene orden para apagar el MAC: se apaga al dormir.
        if self.encendida
            && !self.siete
            && let Err(f) = self.ext(id::EXT_MAC, &ordenes::mac(false))
        {
            notas.push(format!("apagar el MAC: {}", f));
        }
        notas.extend(self.t.dormir());
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.t.despertar()?;
        // Se arranca de cero: el servicio vuelve a poner lo suyo.
        self.olvidar();
        self.eventos.clear();
        self.arrancar()?;
        self.suspendida = false;
        self.perdido = None;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware cargado de nuevo")] })
    }
}

impl<T: Transporte> ControladorWifi for Chip<T> {
    fn chip(&self) -> String {
        format!("MT{:04x}", self.t.chip().0)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        Chip::capacidades(self)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            self.encender_radio()?;
        }
        self.quedan_novedades();
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.listo()?;
        self.detener_busqueda(false);
        self.dejar_de_permanecer();
        for i in 0..self.vifs.len() {
            if let Err(f) = self.quitar_vif(i) {
                self.diario.avisar(format!("quitar la interfaz al apagar: {}", f));
                self.vifs[i] = None;
            }
        }
        self.contextos.clear();
        self.eventos.clear();
        if self.encendida {
            self.encendida = false;
            if !self.siete {
                self.ext(id::EXT_MAC, &ordenes::mac(false))?;
            }
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        self.vigilar();
        self.recoger(numero)
    }

    fn revisar(&mut self) -> Novedades {
        self.vigilar();
        // Un número que no es el de la interrupción: no hay nada que confirmar.
        self.recoger(u32::MAX)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        let r = self.transmitir_trama(envio);
        if r == Err(ErrorTx::ColaLlena) {
            self.quedan_novedades();
        }
        r
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.listo()?;
        if self.indice(i.id).is_some() || self.de_varios(i.id).is_some() {
            self.quitar_interfaz(i.id)?;
        }
        if i.multienlace {
            if !self.mlo || i.modo != Modo::Estacion || self.varias.is_some() {
                return Err(Fallo::no_soportado("varios enlaces"));
            }
            self.esperan.clear();
            self.varias = Some(*i);
        } else {
            self.nueva_vif(i.id, i.modo, i.mac, None)?;
            if i.modo == Modo::Monitor {
                self.uni(id::UNI_FISGON, &ordenes::fisgon(true))?;
            }
        }
        self.quedan_novedades();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id_interfaz: u8) -> Result<(), Fallo> {
        self.listo()?;
        let varios = self.de_varios(id_interfaz).is_some();
        if !varios {
            self.vif(id_interfaz)?;
        }
        while let Some(n) = self.indice(id_interfaz) {
            self.quitar_vif(n)?;
        }
        if varios {
            self.varias = None;
            self.esperan.clear();
        }
        Ok(())
    }

    fn poner_contexto(&mut self, contexto: u8, canal: &Canal) -> Result<(), Fallo> {
        match self.contextos.iter_mut().find(|(i, _)| *i == contexto) {
            Some((_, c)) => *c = *canal,
            None => self.contextos.push((contexto, *canal)),
        }
        for n in 0..self.vifs.len() {
            if self.vifs[n].as_ref().is_some_and(|v| v.contexto == Some(contexto)) {
                self.aplicar_canal(n)?;
            }
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, contexto: u8) -> Result<(), Fallo> {
        self.contextos.retain(|(i, _)| *i != contexto);
        for v in self.vifs.iter_mut().flatten() {
            if v.contexto == Some(contexto) {
                v.contexto = None;
            }
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        if self.de_varios(interfaz).is_some() {
            self.listo()?;
            self.esperan.retain(|e| e.0 != enlace);
            match (self.vif_de(interfaz, enlace), contexto) {
                // Un enlace que el punto no aceptó.
                (Ok(n), None) => return self.quitar_vif(n),
                (Err(_), Some(c)) => {
                    self.esperan.push((enlace, c));
                    return Ok(());
                }
                (Err(_), None) => return Ok(()),
                (Ok(_), Some(_)) => {}
            }
        }
        let n = self.vif_de(interfaz, enlace)?;
        if let Some(v) = self.vifs[n].as_mut() {
            v.contexto = contexto;
        }
        self.aplicar_canal(n)
    }

    fn activar_enlaces(&mut self, interfaz: u8, enlaces: u16) -> Result<(), Fallo> {
        self.listo()?;
        if self.de_varios(interfaz).is_none() {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        // Los dos quedan puestos; los que sobran se quitan.
        for n in 0..self.vifs.len() {
            if self.vifs[n].as_ref().is_some_and(|v| v.id == interfaz && v.enlace_id < 16 && enlaces & 1 << v.enlace_id == 0) {
                self.quitar_vif(n)?;
            }
        }
        Ok(())
    }

    fn proteger(&mut self, interfaz: u8, enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        self.listo()?;
        if ms == 0 {
            self.dejar_de_permanecer();
            self.quedan_novedades();
            return Ok(());
        }
        let n = self.vif_de(interfaz, enlace)?;
        // Sin frecuencia, es el canal del enlace.
        let canal = match mhz {
            Some(mhz) => self
                .canal_de(n)
                .filter(|c| c.primario == mhz)
                .or_else(|| Canal::de_20(mhz))
                .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", mhz)))?,
            None => self.canal_de(n).ok_or_else(|| Fallo::no_soportado("retener un canal sin haberlo elegido"))?,
        };
        if self.permanencia.is_some() {
            self.dejar_de_permanecer();
            // Se cambia de canal, no termina nada para el servicio.
            self.eventos.pop();
        }
        self.ficha_permanencia = self.ficha_permanencia.wrapping_add(1);
        let ficha = self.ficha_permanencia;
        let cuerpo = ordenes::permanecer(n as u8, ficha, &canal, u32::from(ms));
        self.mcu.mandar(&mut self.t, mediatek_wifi::mcu::Orden::Uni(id::UNI_PERMANECER), &cuerpo)?;
        self.permanencia = Some(Permanencia { bss: n as u8, interfaz, ficha, plazo: ahora().saturating_add(i64::from(ms) * 1_000_000) });
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        if self.encendida {
            self.mandar_canales()?;
        }
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.listo()?;
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let n = self.vif(que.interfaz)?;
        let mac = self.vifs[n].as_ref().map(|v| v.mac).unwrap_or(self.mac);
        self.detener_busqueda(false);
        let r = self.empezar_busqueda(que, n as u8, mac);
        self.quedan_novedades();
        r
    }

    fn cancelar_busqueda(&mut self, _interfaz: u8) -> Result<(), Fallo> {
        self.detener_busqueda(true);
        self.quedan_novedades();
        Ok(())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.listo()?;
        let n = match self.de_varios(interfaz) {
            Some(i) => match self.vif_de(interfaz, enlace.id) {
                Ok(n) => n,
                // Al soltar la conexión el enlace puede haberse ido ya.
                Err(_) if enlace.bssid == [0; 6] => return Ok(()),
                Err(_) => self.nacer_enlace(i, enlace)?,
            },
            None => self.vif(interfaz)?,
        };
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        let antes = v.enlace.asociado;
        v.enlace = enlace.clone();
        let (modo, bss) = (v.modo, v.bss);
        if modo == Modo::Estacion && cambios & cambio::ASOCIADO != 0 && (enlace.asociado || antes) {
            if enlace.asociado {
                // Ya con el AID, la calidad de servicio y lo de HE.
                self.poner_bss(n, true)?;
                let propia = self.propia_de(n)?;
                if self.siete {
                    self.w7_propia(n, false)?;
                } else {
                    self.uni(id::UNI_ESTACION, &estaciones::propia(&propia, Self::fila_propia(n), true))?;
                }
                if let Some(p) = self.pares.iter().position(|p| p.bss == n) {
                    self.mandar_estacion(p, false)?;
                }
                if !self.siete {
                    self.uni(id::UNI_BSS, &ordenes::bss_balizas(n as u8, enlace.intervalo, enlace.dtim))?;
                    self.ce(id::CE_SIN_CONEXION, &ordenes::sin_conexion(n as u8))?;
                    self.ce(id::CE_CONECTADO, &ordenes::conectado(n as u8, enlace.dtim, enlace.aid, enlace.intervalo))?;
                }
                self.poner_edca(n)?;
            } else {
                // La red se dejó: la próxima puede cifrar distinto.
                if let Some(v) = self.vifs[n].as_mut() {
                    v.cifrado = 0;
                }
                if !self.siete {
                    self.ce(id::CE_SIN_CONEXION, &ordenes::sin_conexion(n as u8))?;
                }
            }
        } else if bss && cambios & (cambio::EDCA | cambio::HE | cambio::HT | cambio::BALIZA) != 0 {
            if cambios & cambio::EDCA != 0 {
                self.poner_edca(n)?;
            }
            if cambios & (cambio::HE | cambio::HT | cambio::BALIZA) != 0 {
                self.poner_bss(n, true)?;
            }
        }
        Ok(())
    }

    fn estacion(&mut self, e: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.listo()?;
        if !e.multienlace {
            let indice = self.vif(e.interfaz)?;
            return self.par_de(indice, e, estado);
        }
        // Un par por enlace puesto, cada uno con lo de su enlace.
        let mut puestos = 0;
        for enlace in &e.enlaces {
            let Ok(indice) = self.vif_de(e.interfaz, enlace.enlace) else { continue };
            let suya = Estacion { enlaces: alloc::vec![enlace.clone()], ..e.clone() };
            self.par_de(indice, &suya, estado)?;
            puestos += 1;
        }
        if puestos == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "una estación sin ningún enlace puesto"));
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, estacion: u16) -> Result<(), Fallo> {
        self.listo()?;
        let mut r = Ok(());
        while let Some(n) = self.pares.iter().position(|p| p.datos.id == estacion) {
            r = r.and(self.soltar_estacion(n));
        }
        self.quedan_novedades();
        r
    }

    fn poner_clave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        self.listo()?;
        if estaciones::codigo_de_cifrado(c.cifrado).is_none() || c.indice > 3 {
            return Err(Fallo::no_soportado("un cifrado que hace el servicio"));
        }
        match c.estacion {
            // La de pareja, en el par de cada enlace.
            Some(e) => {
                let suyos: Vec<(usize, u16)> = self.pares.iter().filter(|p| p.datos.id == e).map(|p| (p.bss, p.fila)).collect();
                if suyos.is_empty() {
                    return Err(Fallo::nuevo(Causa::Argumento, "la estación no está puesta"));
                }
                for (n, fila) in suyos {
                    self.instalar(n, fila, Some(e), c)?;
                }
            }
            // La de grupo, en la interfaz de su enlace.
            None => {
                let n = self.vif_de(c.interfaz, c.enlace)?;
                let wep = matches!(c.cifrado, Cifrado::Wep40 | Cifrado::Wep104);
                // Cada fila guarda una clave: las WEP que no son la de envío las
                // hace el servicio.
                if wep && !c.para_enviar {
                    return Err(Fallo::no_soportado("una clave WEP que no es la de envío"));
                }
                self.instalar(n, Self::fila_propia(n), None, c)?;
                let estacion = self.vifs[n].as_ref().is_some_and(|v| v.modo == Modo::Estacion);
                if wep && estacion {
                    let suyos: Vec<(u16, u16)> = self.pares.iter().filter(|p| p.bss == n).map(|p| (p.datos.id, p.fila)).collect();
                    for (e, fila) in suyos {
                        self.instalar(n, fila, Some(e), c)?;
                    }
                }
                if let Some(v) = self.vifs[n].as_mut() {
                    v.wep = wep && estacion;
                }
            }
        }
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, enlace: u8, _indice: u8) -> Result<(), Fallo> {
        self.listo()?;
        // (interfaz, fila, de qué estación)
        let mut destinos: Vec<(usize, u16, Option<u16>)> = match estacion {
            Some(e) => self.pares.iter().filter(|p| p.datos.id == e).map(|p| (p.bss, p.fila, estacion)).collect(),
            None => self.vif_de(interfaz, enlace).map(|n| alloc::vec![(n, Self::fila_propia(n), None)]).unwrap_or_default(),
        };
        // La WEP estaba también en la fila del punto.
        if estacion.is_none()
            && let Ok(n) = self.vif_de(interfaz, enlace)
            && self.vifs[n].as_mut().is_some_and(|v| core::mem::take(&mut v.wep))
        {
            destinos.extend(self.pares.iter().filter(|p| p.bss == n).map(|p| (n, p.fila, Some(p.datos.id))));
        }
        for (n, fila, estacion) in destinos {
            let Some(omac) = self.vifs[n].as_ref().map(|v| v.omac) else { continue };
            let muar = if estacion.is_some() { omac } else { 0xe };
            if self.siete {
                let mac = estacion.and_then(|e| self.mac_de_par(e, n));
                self.w7_clave(n, fila, muar, mac, None)?;
            } else if let Some(cuerpo) = estaciones::clave(n as u8, fila, muar, None, false) {
                self.uni(id::UNI_ESTACION, &cuerpo)?;
            }
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, accion: AccionBa) -> Result<u16, Fallo> {
        self.listo()?;
        if let Some(p) = self.pares.iter_mut().find(|p| p.datos.id == estacion)
            && let Some(aviso) = junta::aviso(estacion, &mut p.junta, tid, &accion, JUNTA)
        {
            self.eventos.push(aviso);
            self.avisarse();
        }
        let tid = tid & 7;
        // Con varios enlaces, en el par de cada uno.
        let suyos: Vec<(usize, u16, Mac)> = self
            .pares
            .iter()
            .filter(|p| p.datos.id == estacion)
            .map(|p| (p.bss, p.fila, p.datos.enlaces.first().map(|e| e.mac).unwrap_or(p.datos.mac)))
            .collect();
        let p = self.pares.iter().find(|p| p.datos.id == estacion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la estación no está puesta"))?;
        let siguiente = (p.secuencia[usize::from(tid)] + 1) & 0xfff;
        let (a, respuesta) = match accion {
            AccionBa::PrepararEnvio => return Ok(siguiente),
            AccionBa::RecibirDesde { secuencia, ventana, amsdu } => {
                let ventana = ventana.min(64);
                (Agregacion { tid, envio: false, poner: true, secuencia, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeRecibir => (Agregacion { tid, envio: false, poner: false, secuencia: 0, ventana: 0, amsdu: false }, 0),
            AccionBa::Enviar { ventana, amsdu } => {
                let ventana = ventana.min(64);
                (Agregacion { tid, envio: true, poner: true, secuencia: siguiente, ventana, amsdu }, ventana)
            }
            AccionBa::DejarDeEnviar => (Agregacion { tid, envio: true, poner: false, secuencia: 0, ventana: 0, amsdu: false }, 0),
        };
        for (n, fila, mac) in suyos {
            if self.siete {
                let omac = self.vifs[n].as_ref().map(|v| v.omac).unwrap_or(0);
                self.w7_agregacion(n as u8, omac, fila, &a).map_err(|f| f.en("cambiar la agregación"))?;
            } else {
                for cuerpo in estaciones::agregacion(n as u8, fila, mac, &a) {
                    self.uni(id::UNI_ESTACION, &cuerpo).map_err(|f| f.en("cambiar la agregación"))?;
                }
            }
        }
        Ok(respuesta)
    }

    fn ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        if self.vifs[n].as_ref().is_none_or(|v| v.modo != Modo::Estacion) {
            return Err(Fallo::no_soportado("el ahorro de energía fuera del modo estación"));
        }
        for n in 0..self.vifs.len() {
            if self.vifs[n].as_ref().is_some_and(|v| v.id == interfaz) {
                self.uni(id::UNI_BSS, &ordenes::bss_ahorro(n as u8, a.activo))?;
            }
        }
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let p = self.pares.iter().find(|p| p.datos.id == estacion)?;
        Some(MedidasEstacion {
            senal: p.senal,
            tasa_tx: p.tasa_tx,
            tasa_rx: p.tasa_rx,
            tx_reintentos: p.reintentos,
            tx_fallidas: p.fallidas,
            sin_actividad_ms: u32::try_from(ahora().saturating_sub(p.ultima) / 1_000_000).unwrap_or(u32::MAX),
        })
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.listo()?;
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        if v.modo != Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("balizas fuera del modo punto de acceso"));
        }
        let puesto = v.bss;
        v.baliza = baliza.cloned();
        if let Some(b) = baliza {
            v.enlace.intervalo = b.intervalo;
            v.enlace.dtim = b.dtim;
        }
        let (dtim, intervalo) = (v.enlace.dtim, v.enlace.intervalo);
        match baliza {
            Some(_) => {
                if !puesto {
                    self.poner_bss(n, true)?;
                    if self.siete {
                        self.w7_propia(n, true)?;
                    } else {
                        self.ce(id::CE_SIN_CONEXION, &ordenes::sin_conexion(n as u8))?;
                        self.ce(id::CE_CONECTADO, &ordenes::conectado(n as u8, dtim, 0, intervalo))?;
                        let propia = self.propia_de(n)?;
                        self.uni(id::UNI_ESTACION, &estaciones::propia(&propia, Self::fila_propia(n), true))?;
                    }
                    self.poner_edca(n)?;
                }
                self.mandar_baliza(n)
            }
            None if puesto => {
                if !self.siete {
                    self.ce(id::CE_SIN_CONEXION, &ordenes::sin_conexion(n as u8))?;
                }
                self.poner_bss(n, false)
            }
            None => Ok(()),
        }
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let n = self.vif(interfaz)?;
        let Some(v) = self.vifs[n].as_mut() else { return Err(ausente_de_interfaz(interfaz)) };
        let Some(byte) = v.tim.get_mut(usize::from(aid / 8)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "un AID fuera del mapa TIM"));
        };
        let antes = *byte;
        let bit = 1u8 << (aid % 8);
        *byte = if hay { antes | bit } else { antes & !bit };
        if *byte != antes { self.mandar_baliza(n) } else { Ok(()) }
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.listo()?;
        // Bits del filtro del firmware: activo, FCS mala, control y otras redes.
        let mut marcas: u32 = 1 << 31;
        if f.fcs_mal {
            marcas |= 1 << 2;
        }
        if f.control {
            marcas |= 1 << 5;
        }
        if f.otras_balizas || f.ajenas {
            marcas |= 1 << 6;
        }
        if self.siete { self.w7_filtrar(marcas) } else { self.ce(id::CE_FILTRO, &ordenes::filtro(marcas)) }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        c.otros.push((String::from("órdenes sin respuesta"), u64::from(self.mcu.sin_respuesta)));
        c
    }
}
