//! Los espacios de nombres como unidades: buscarlos, reconocer su formato y ver
//! qué cambió.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::almacenamiento::{
    CambioUnidad, Contadores, IdUnidad, InfoUnidad, Limites, LimitesDescarte, Lugar, TipoUnidad, Transporte, estado as en, sabe,
};

use crate::controlador::{Nvme, PAGINA, lista_espacios};
use crate::datos::{Descriptores, IdEspacio, VERSION_1_1, VERSION_1_3, cns};
use crate::rarezas::bit;

/// Bytes por orden como mucho, aunque el aparato admita más.
const MAX_BYTES: u64 = 1 << 20;
/// Espacios que se miran en uno que no da la lista de los activos.
const MAX_ESPACIOS: u32 = 1024;

pub(crate) struct Espacio {
    id: IdUnidad,
    pub nsid: u32,
    pub info: InfoUnidad,
    /// Por qué no se pueden leer sus sectores; las órdenes crudas sí se atienden.
    pub inservible: Option<String>,
    /// Tipo de protección que el aparato pone y comprueba solo; 0 ninguna.
    pub proteccion: u8,
    pub ceros_liberan: bool,
    /// Lo es el espacio, y no por la salud del aparato.
    pub solo_lectura: bool,
    /// Se fue: se retira cuando no le quede nada en curso.
    pub yendose: Option<String>,
    pub contadores: Contadores,
    pub registro: Vec<String>,
}

impl Espacio {
    pub fn info_id(&self) -> IdUnidad {
        self.id
    }

    /// Si `otro` es lo mismo a los ojos de quien lo usa.
    fn igual(&self, otro: &Espacio) -> bool {
        let (a, b) = (&self.info, &otro.info);
        (a.sectores, a.tamano_sector, a.tamano_fisico, a.metadatos, a.estado, a.sabe) == (b.sectores, b.tamano_sector, b.tamano_fisico, b.metadatos, b.estado, b.sabe)
            && a.limites == b.limites
            && a.descarte == b.descarte
            && a.firmware == b.firmware
            && self.inservible == otro.inservible
    }

    /// Si detrás de su número hay ahora otro disco.
    fn es_otro(&self, otro: &Espacio) -> bool {
        self.info.serie != otro.info.serie || self.info.identificador != otro.info.identificador
    }
}

impl Nvme {
    /// Los números de los espacios que hay.
    fn activos(&mut self) -> Result<Vec<u32>, Fallo> {
        if self.version < VERSION_1_1 || self.rarezas.tiene(bit::CNS_VIEJO) {
            return Ok((1..=self.id.espacios.min(MAX_ESPACIOS)).collect());
        }
        let mut todos: Vec<u32> = Vec::new();
        // Cada página trae los que siguen al último, en orden.
        loop {
            let desde = todos.last().copied().unwrap_or(0);
            let tanda = lista_espacios(&self.identificar(cns::ACTIVOS, desde)?);
            let llena = tanda.len() == PAGINA / 4;
            if tanda.first().is_some_and(|&n| n <= desde) {
                return Err(Fallo::protocolo("la lista de espacios de nombres no avanza"));
            }
            todos.extend(tanda);
            if !llena || todos.len() >= MAX_ESPACIOS as usize {
                return Ok(todos);
            }
        }
    }

    /// Busca los espacios de nombres y anuncia lo que cambió.
    pub(crate) fn escanear(&mut self) {
        let numeros = match self.activos() {
            Ok(n) => n,
            Err(f) => {
                self.diario.avisar(format!("no se pudieron listar los espacios de nombres: {}", f));
                return;
            }
        };
        for &nsid in &numeros {
            let nuevo = match self.reconocer(nsid) {
                Ok(Some(e)) => e,
                Ok(None) => {
                    self.retirar(nsid, "ya no tiene capacidad");
                    continue;
                }
                Err(f) => {
                    // Un tropiezo no es motivo para soltar un disco en uso.
                    self.diario.avisar(format!("espacio de nombres {}: {}", nsid, f));
                    if self.por_reiniciar.is_some() {
                        return;
                    }
                    continue;
                }
            };
            self.actualizar(nuevo);
        }
        let idos: Vec<u32> = self.espacios.iter().map(|e| e.nsid).filter(|n| !numeros.contains(n)).collect();
        for nsid in idos {
            self.retirar(nsid, "el espacio de nombres ya no existe");
        }
        if self.espacios.is_empty() {
            self.diario.anotar("no tiene espacios de nombres en uso");
        }
    }

    fn retirar(&mut self, nsid: u32, motivo: &str) {
        for e in self.espacios.iter_mut().filter(|e| e.nsid == nsid) {
            e.yendose.get_or_insert_with(|| format!("espacio {}: {}", nsid, motivo));
        }
    }

    fn actualizar(&mut self, mut nuevo: Espacio) {
        let nsid = nuevo.nsid;
        if let Some(viejo) = self.espacios.iter_mut().find(|e| e.nsid == nsid && e.yendose.is_none()) {
            if !viejo.es_otro(&nuevo) {
                // De solo lectura por salud: eso lo dice otro registro.
                if viejo.info.esta(en::SOLO_LECTURA) && !viejo.solo_lectura {
                    nuevo.info.estado |= en::SOLO_LECTURA;
                }
                if !viejo.igual(&nuevo) {
                    let cambio = CambioUnidad::Cambio { id: viejo.id, info: Box::new(nuevo.info.clone()) };
                    self.novedades.cambios.push(cambio);
                }
                nuevo.id = viejo.id;
                nuevo.contadores = core::mem::take(&mut viejo.contadores);
                nuevo.registro = core::mem::take(&mut viejo.registro);
                *viejo = nuevo;
                return;
            }
            viejo.yendose = Some(format!("espacio {}: ahora es otro disco", nsid));
        }
        nuevo.id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.novedades.cambios.push(CambioUnidad::Nueva { id: nuevo.id, info: Box::new(nuevo.info.clone()) });
        self.espacios.push(nuevo);
    }

    /// `None` si el espacio no está en uso.
    fn reconocer(&mut self, nsid: u32) -> Result<Option<Espacio>, Fallo> {
        let crudo = self.identificar(cns::ESPACIO, nsid)?;
        let id = IdEspacio::de(&crudo);
        if id.sectores == 0 {
            return Ok(None);
        }
        let mut notas = Vec::new();
        let mut d = Descriptores::default();
        if self.version >= VERSION_1_3 && !self.rarezas.tiene(bit::SIN_DESCRIPTORES | bit::CNS_VIEJO) {
            match self.identificar(cns::DESCRIPTORES, nsid) {
                Ok(b) => d = Descriptores::de(&b),
                Err(f) => notas.push(format!("sin descriptores: {}", f)),
            }
        }

        // Con 8 bytes de protección el aparato los pone y los quita él, y nadie
        // más los ve. Otros metadatos habría que moverlos con los datos.
        let protegido = id.proteccion != 0 && id.metadatos == 8;
        let inservible = if d.juego != 0 {
            Some(format!("usa el juego de órdenes {} y no el de sectores", d.juego))
        } else if !(9..=16).contains(&id.potencia) {
            Some(format!("sus sectores miden 2^{} bytes", id.potencia))
        } else if id.metadatos != 0 && !protegido {
            let donde = if id.metadatos_seguidos { "junto a" } else { "aparte de" };
            Some(format!("su formato lleva {} bytes de metadatos {} cada sector: hay que darle otro formato", id.metadatos, donde))
        } else {
            None
        };
        let sector = if (9..=16).contains(&id.potencia) { 1u32 << id.potencia } else { 512 };

        let pagina_minima = self.cap.pagina_minima;
        let en_paginas = |n: u8| 1u64.checked_shl(u32::from(n) + pagina_minima).unwrap_or(u64::MAX);
        let mdts = if self.id.mdts == 0 { u64::MAX } else { en_paginas(self.id.mdts) };
        let bytes = mdts.min(MAX_BYTES).max(PAGINA as u64);
        let sectores = (bytes / u64::from(sector)).max(1) as u32;
        let con_sgl = self.id.sgl != 0;
        let limites = Limites {
            sectores,
            tramos: 256,
            bytes_tramo: MAX_BYTES as u32,
            alineacion: 4,
            frontera: 0,
            sin_huecos: if con_sgl { 0 } else { PAGINA as u32 },
            profundidad: self.fichas_es as u32,
        };

        let sirve = inservible.is_none();
        let mut descarte = LimitesDescarte::default();
        let mut sabe = sabe::SALUD | sabe::CRUDA_NVME | sabe::COLA;
        if self.id.cache {
            sabe |= sabe::VACIAR;
        }
        if sirve && !self.rarezas.tiene(bit::SIN_FUA) {
            sabe |= sabe::FUA;
        }
        if sirve && self.id.descarta {
            let l = self.limites_nvm;
            sabe |= sabe::DESCARTAR;
            descarte.rangos = if l.rangos == 0 { 256 } else { u32::from(l.rangos) };
            descarte.sectores = if l.por_rango == 0 { u32::MAX } else { l.por_rango };
            if l.por_orden != 0 {
                descarte.sectores = u32::try_from(l.por_orden).unwrap_or(u32::MAX).min(descarte.sectores);
                let caben = (l.por_orden / u64::from(descarte.sectores)).clamp(1, 256) as u32;
                descarte.rangos = descarte.rangos.min(caben);
            }
            descarte.granularidad = id.descarte.max(1);
            if id.descarte_en_ceros || self.rarezas.tiene(bit::DESCARTE_EN_CEROS) {
                sabe |= sabe::DESCARTE_EN_CEROS;
            }
        }
        if sirve && self.id.pone_ceros && !self.rarezas.tiene(bit::SIN_CEROS) {
            sabe |= sabe::CEROS;
            // Con su propio límite, ese; si no, el de cualquier orden.
            let bytes = if self.limites_nvm.ceros != 0 { en_paginas(self.limites_nvm.ceros) } else { mdts };
            descarte.ceros = (bytes / u64::from(sector)).clamp(1, 1 << 16) as u32;
        }

        let mut estado = 0;
        let mut poner = |si: bool, bits: u32| {
            if si {
                estado |= bits;
            }
        };
        poner(self.cache_puesta, en::CACHE_ESCRITURA);
        poner(id.solo_lectura, en::SOLO_LECTURA);
        poner(protegido, en::PROTECCION);
        poner(!sirve, en::CAIDA);

        // Lo que escribe entero aunque se corte la corriente acota al físico.
        let atomico = if id.atomico != 0 { id.atomico } else { u32::from(self.id.atomico) + 1 };
        let fisico = id.escritura.max(1).min(atomico);
        let fisico = if fisico.is_power_of_two() { sector.saturating_mul(fisico) } else { sector };
        let optimo = match (id.frontera, id.conviene) {
            _ if self.rarezas.tiene(bit::FRANJAS) => sectores,
            (0, n) => n,
            (n, _) => u32::from(n),
        };
        if let Some(m) = &inservible {
            notas.push(m.clone());
        }
        if protegido {
            notas.push(format!("protección de extremo a extremo de tipo {}, la pone y la comprueba el aparato", id.proteccion));
        }
        if let Some(u) = d.uuid {
            notas.push(format!("UUID {}", u.iter().map(|b| format!("{:02x}", b)).collect::<String>()));
        }

        let info = InfoUnidad {
            tipo: TipoUnidad::Disco,
            transporte: Transporte::Nvme,
            lugar: Lugar { puerto: u32::from(self.id.numero), objetivo: 0, unidad: u64::from(nsid) },
            fabricante: format!("{:04x}", self.id.fabricante),
            modelo: self.id.modelo.clone(),
            serie: self.id.serie.clone(),
            firmware: self.id.firmware.clone(),
            identificador: self.identificador(&id, &d),
            sectores: if sirve { id.sectores } else { 0 },
            tamano_sector: sector,
            tamano_fisico: fisico,
            optimo,
            metadatos: u32::from(id.metadatos),
            limites,
            descarte,
            sabe,
            estado,
            rotacion: 1,
            velocidad: self.enlace.velocidad(),
            aviso: self.enlace.aviso(),
            cola: self.fichas_es as u32,
            identificacion: crudo,
            notas,
            ..InfoUnidad::default()
        };
        Ok(Some(Espacio {
            id: 0,
            nsid,
            info,
            inservible,
            proteccion: if protegido { id.proteccion } else { 0 },
            ceros_liberan: id.ceros_liberan,
            solo_lectura: id.solo_lectura,
            yendose: None,
            contadores: Contadores::default(),
            registro: Vec::new(),
        }))
    }

    /// El NGUID o el EUI-64; vacío si no tiene o si el modelo los repite.
    fn identificador(&self, id: &IdEspacio, d: &Descriptores) -> Vec<u8> {
        if self.rarezas.tiene(bit::ID_REPETIDO) {
            return Vec::new();
        }
        let nguid = d.nguid.unwrap_or(id.nguid);
        let eui64 = d.eui64.unwrap_or(id.eui64);
        if nguid != [0; 16] {
            nguid.to_vec()
        } else if eui64 != [0; 8] {
            eui64.to_vec()
        } else {
            Vec::new()
        }
    }
}
