//! Cargar el firmware y ponerlo a andar.
//!
//! - Hasta la serie 9000 se copia sección por sección a la memoria del chip, por
//!   el canal de servicio del FH, y se sueltan sus procesadores.
//! - Desde 22000 se le deja en memoria un contexto que dice dónde está todo
//!   (firmware, anillos, cola de órdenes) y el chip lo toma solo. Desde AX210
//!   además arranca con un cargador propio (IML) y pide aparte los datos de la
//!   plataforma (PNVM).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::pci::Coherente;
use controlador::pci::dma::publicar;
use controlador::Fallo;

use crate::chip::Familia;
use crate::colas::tamano;
use crate::interrupcion::Mascara;
use crate::recibir::Paq;
use crate::reg::*;
use crate::transporte::Transporte;
use crate::ucode::{Clase, Pnvm, SEPARADOR_CPU, SEPARADOR_PAGINAS, Seccion, Ucode};

/// Entradas de cada tabla de secciones del contexto.
const SECCIONES: usize = 64;
/// La parte alta de la memoria interna, que el FH no ve sin pedirlo.
const EXTENDIDA: core::ops::RangeInclusive<u32> = 0x4_0000..=0x5_7fff;

/// Lo que el chip lee mientras arranca.
pub(crate) struct Contexto {
    /// El contexto de 22000 o, desde AX210, el «scratch» con lo mismo.
    principal: Coherente,
    info: Option<Coherente>,
    _indice: Option<Coherente>,
    iml: Option<Coherente>,
    /// Las secciones del LMAC y del UMAC, que tras arrancar ya no se leen.
    imagen: Vec<Coherente>,
    pnvm: Vec<Coherente>,
}

impl Transporte {
    /// Carga la imagen `clase` de `u` y la pone a andar. `preparar` se llama con
    /// el chip encendido y antes de cargar, para lo que cada módulo le escribe.
    /// Falta después esperar su señal de vida (`esperar_vida`).
    pub fn cargar(&mut self, u: &Ucode, clase: Clase, preparar: &dyn Fn(&mut Transporte) -> Result<(), Fallo>) -> Result<(), Fallo> {
        self.firmware_vivo = false;
        self.caido = false;
        self.tablas = Default::default();
        self.tomar_de_la_empresa()?;
        self.r.escribir32(INT, u32::MAX);
        self.cerrar();
        self.r.escribir32(DRV_GP1_CLR, GP1_RFKILL);
        self.r.escribir32(DRV_GP1_CLR, GP1_CMD_BLOCKED);
        self.r.escribir32(INT, u32::MAX);
        self.dar_energia()?;
        self.repartir_causas()?;
        if !self.mac.gen2() {
            self.alimentacion_principal()?;
        }
        preparar(self)?;
        self.preparar_rx()?;
        if self.mac.gen2() {
            self.preparar_ordenes()?;
        } else {
            self.preparar_tx()?;
        }
        if self.mac.sombra {
            self.r.cambiar32(MAC_SHADOW, 0, 0x800f_ffff);
        }
        self.r.escribir32(DRV_GP1_CLR, GP1_RFKILL);
        self.r.escribir32(DRV_GP1_CLR, GP1_RFKILL);

        if self.mac.gen2() {
            self.desde_contexto(u, clase)
        } else {
            self.abrir(Mascara::Copia);
            if self.mac.familia >= Familia::S8000 { self.copiar_firmado(u, clase) } else { self.copiar_simple(u, clase) }
        }
        .map_err(|f| f.en(&format!("cargar {}", u.nombre)))
    }

    /// Espera la señal de vida del firmware, y abre órdenes y colas.
    pub fn esperar_vida(&mut self, plazo_us: u64) -> Result<Paq, Fallo> {
        let vida = self.esperar_aviso(0, 0x01, plazo_us)?;
        self.firmware_vivo = true;
        if self.mac.gen2() {
            if let Some(c) = &mut self.contexto {
                c.imagen.clear();
                c.iml = None;
            }
        } else {
            self.empezar_tx()?;
        }
        self.abrir(Mascara::Todas);
        Ok(vida)
    }

    pub fn vivo(&self) -> bool {
        self.firmware_vivo && !self.caido
    }

    // Primera generación.

    fn copiar_simple(&mut self, u: &Ucode, clase: Clase) -> Result<(), Fallo> {
        let secciones = u.secciones(clase);
        let siguiente = self.copiar_tanda(u, secciones, 0, None)?;
        if u.procesadores == 2 {
            self.escribir_prph(LMPM_CPU2_HDR, LMPM_CPU2_HDR_MEM)?;
            self.copiar_tanda(u, secciones, siguiente + 1, None)?;
        }
        self.abrir(Mascara::Todas);
        // Suelta el procesador.
        self.r.escribir32(RESET, 0);
        Ok(())
    }

    /// Desde 8000 el chip comprueba la firma de cada sección: hay que decirle
    /// cuántas van.
    fn copiar_firmado(&mut self, u: &Ucode, clase: Clase) -> Result<(), Fallo> {
        self.escribir_prph(WFPM_GP2, 0x0101_0101)?;
        self.escribir_prph(RELEASE_CPU_RESET, RELEASE_CPU_RESET_BIT)?;
        let secciones = u.secciones(clase);
        let siguiente = self.copiar_tanda(u, secciones, 0, Some(0))?;
        self.abrir(Mascara::Todas);
        self.con_nic(|t| t.r.escribir32(FH_UCODE_LOAD_STATUS, 0xffff))?;
        self.copiar_tanda(u, secciones, siguiente + 1, Some(16))?;
        self.con_nic(|t| t.r.escribir32(FH_UCODE_LOAD_STATUS, 0xffff_ffff))
    }

    /// Copia desde `primera` hasta un separador. Devuelve dónde se detuvo.
    fn copiar_tanda(&mut self, u: &Ucode, secciones: &[Seccion], primera: usize, avisar: Option<u32>) -> Result<usize, Fallo> {
        let mut hechas = 1u32;
        let mut n = primera;
        while let Some(s) = secciones.get(n) {
            if s.destino == SEPARADOR_CPU || s.destino == SEPARADOR_PAGINAS {
                break;
            }
            self.copiar_seccion(s.destino, u.bytes(s)).map_err(|f| f.en(&format!("sección {} (a {:#x})", n, s.destino)))?;
            if let Some(corrido) = avisar {
                self.con_nic(|t| {
                    let v = t.r.leer32(FH_UCODE_LOAD_STATUS);
                    t.r.escribir32(FH_UCODE_LOAD_STATUS, v | hechas << corrido);
                })?;
                hechas = hechas << 1 & 0xffff | 1;
            }
            n += 1;
        }
        Ok(n)
    }

    fn copiar_seccion(&mut self, destino: u32, datos: &[u8]) -> Result<(), Fallo> {
        // De a poco si no hay un bloque grande seguido.
        let trozo = [FH_TB_MAX, 0x4000, 0x1000].into_iter().find_map(|n| self.dma.coherente(n).ok().map(|c| (n, c)));
        let Some((maximo, memoria)) = trozo else {
            return Err(Fallo::protocolo("no hay memoria para copiar el firmware"));
        };
        for (n, parte) in datos.chunks(maximo).enumerate() {
            let a = destino.wrapping_add((n * maximo) as u32);
            let alta = EXTENDIDA.contains(&a);
            if alta {
                self.modificar_prph(LMPM_CHICK, 0, LMPM_CHICK_EXTENDED)?;
            }
            memoria.copiar_a(0, parte);
            publicar();
            let salida = self.copiar_trozo(a, memoria.bus(), parte.len());
            if alta {
                self.modificar_prph(LMPM_CHICK, LMPM_CHICK_EXTENDED, 0)?;
            }
            salida?;
        }
        Ok(())
    }

    fn copiar_trozo(&mut self, destino: u32, bus: u64, largo: usize) -> Result<(), Fallo> {
        self.vistas.copiado = false;
        self.con_nic(|t| {
            let canal = FH_CANAL_SERVICIO;
            t.r.escribir32(fh_tx_config(canal), 0);
            t.r.escribir32(FH_SRVC_SRAM_9, destino);
            t.r.escribir32(FH_TFDIB_CTRL0_9, bus as u32);
            t.r.escribir32(FH_TFDIB_CTRL1_9, ((bus >> 32) as u32 & 0xf) << 28 | largo as u32);
            // Un descriptor, el primero, y vale.
            t.r.escribir32(fh_tx_buf_sts(canal), 1 << 20 | 1 << 12 | FH_TX_BUF_VALID);
            t.r.escribir32(fh_tx_config(canal), FH_TX_ENABLE | FH_TX_IRQ_FIN);
        })?;
        let hecho = espera::hasta(5_000_000, || {
            self.mirar();
            self.vistas.copiado || self.vistas.error_chip || self.ausente
        });
        self.comprobar_presencia()?;
        if hecho && self.vistas.copiado { Ok(()) } else { Err(Fallo::plazo("copiar un trozo del firmware")) }
    }

    /// Lo que un firmware de 8000 y 9000 trae para paginar: la cabecera firmada y
    /// los bloques de 32 KiB. Quedan en memoria mientras viva; devuelve sus
    /// direcciones, la cabecera primero, y las páginas del último bloque.
    pub fn poner_paginas(&mut self, u: &Ucode, clase: Clase) -> Result<Option<(Vec<u64>, u32)>, Fallo> {
        let total = u.paginas(clase) as usize;
        if total == 0 {
            return Ok(None);
        }
        let secciones = u.secciones(clase);
        let inicio = secciones.iter().position(|s| s.destino == SEPARADOR_PAGINAS);
        let par = inicio.and_then(|n| Some((secciones.get(n + 1)?, secciones.get(n + 2)?)));
        let Some((cabecera, paginas)) = par else {
            return Err(Fallo::protocolo("el firmware dice que pagina y no trae las páginas"));
        };
        let (cabecera, paginas) = (u.bytes(cabecera), u.bytes(paginas));
        if cabecera.len() > 4096 || paginas.len() != total {
            return Err(Fallo::protocolo(format!("las páginas del firmware miden {} bytes y dice {}", paginas.len(), total)));
        }
        self.paginado.clear();
        let mut buses = Vec::new();
        let memoria = self.dma.coherente(4096)?;
        memoria.copiar_a(0, cabecera);
        buses.push(memoria.bus());
        self.paginado.push(memoria);
        for bloque in paginas.chunks(0x8000) {
            let memoria = self.dma.coherente(0x8000)?;
            memoria.copiar_a(0, bloque);
            buses.push(memoria.bus());
            self.paginado.push(memoria);
        }
        publicar();
        let ultimas = (total / 4096 - (buses.len() - 2) * 8) as u32;
        Ok(Some((buses, ultimas)))
    }

    // Segunda generación.

    /// Pone en memoria las secciones y escribe sus direcciones en la tabla que
    /// empieza en `en`: UMAC, LMAC y páginas.
    fn poner_secciones(&mut self, u: &Ucode, clase: Clase, tabla: &Coherente, en: usize) -> Result<Vec<Coherente>, Fallo> {
        let mut imagen = Vec::new();
        self.paginado.clear();
        let mut grupo = 0usize;
        let mut lugar = 0usize;
        for s in u.secciones(clase) {
            if s.destino == SEPARADOR_CPU || s.destino == SEPARADOR_PAGINAS {
                grupo += 1;
                lugar = 0;
                continue;
            }
            // En el archivo van LMAC, UMAC y páginas; en la tabla, el UMAC antes.
            let base = match grupo {
                0 => SECCIONES,
                1 => 0,
                2 => 2 * SECCIONES,
                _ => return Err(Fallo::protocolo("el firmware trae más de tres grupos de secciones")),
            };
            if lugar >= SECCIONES {
                return Err(Fallo::protocolo("el firmware trae más de 64 secciones en un grupo"));
            }
            let datos = u.bytes(s);
            let memoria = self.dma.coherente(datos.len().max(1))?;
            memoria.copiar_a(0, datos);
            tabla.copiar_a(en + 8 * (base + lugar), &memoria.bus().to_le_bytes());
            lugar += 1;
            if grupo == 2 {
                self.paginado.push(memoria);
            } else {
                imagen.push(memoria);
            }
        }
        Ok(imagen)
    }

    fn desde_contexto(&mut self, u: &Ucode, clase: Clase) -> Result<(), Fallo> {
        if core::mem::take(&mut self.reinicio_total) && self.mac.familia >= Familia::Sc {
            self.nota(String::from("el firmware pidió reiniciar también la parte que comparte con el Bluetooth"));
            self.lanzar(u, clase, true)?;
            let bien = espera::hasta(250_000, || {
                self.mirar();
                self.vistas.fin_reinicio || self.vistas.error() || self.ausente
            }) && self.vistas.fin_reinicio;
            if !bien {
                return Err(Fallo::plazo("reiniciar la parte compartida del chip"));
            }
            espera::pausa_ms(10);
            self.abrir_chip()?;
            self.r.escribir32(INT, u32::MAX);
            self.cerrar();
            self.dar_energia()?;
            self.repartir_causas()?;
            self.preparar_rx()?;
            self.preparar_ordenes()?;
            self.r.cambiar32(MAC_SHADOW, 0, 0x800f_ffff);
        }
        self.lanzar(u, clase, false)
    }

    fn lanzar(&mut self, u: &Ucode, clase: Clase, reinicio_total: bool) -> Result<(), Fallo> {
        let nuevo = self.mac.familia >= Familia::Ax210;
        if nuevo {
            self.contexto_nuevo(u, clase, reinicio_total)?;
        } else {
            self.contexto_22000(u, clase)?;
        }
        let ram_ocupada = self.latencia()?;
        match self.mac.familia {
            f if f >= Familia::Bz => {
                self.r.escribir32(FUNC_SCRATCH, FUNC_SCRATCH_INIT);
                self.r.cambiar32(GP_CNTRL, 0, GP_BZ_ROM_START);
            }
            _ => self.escribir_umac(UREG_CPU_INIT_RUN, 1)?,
        }
        if ram_ocupada {
            // Con el enlace en reposo el cargador no avanza: se lo tiene activo
            // leyendo registros mientras tanto.
            let desde = biblioteca::tiempo::monotonico();
            while biblioteca::tiempo::monotonico().saturating_sub(desde) < 100_000_000 {
                if self.r.leer32(MSIX_HW_CAUSA) & MHW_IML != 0 {
                    break;
                }
                let _ = self.r.leer32(LTR_LAST_MSG);
            }
        }
        Ok(())
    }

    fn contexto_22000(&mut self, u: &Ucode, clase: Clase) -> Result<(), Fallo> {
        let c = self.dma.coherente(1792)?;
        let (libres, usados, estado) = self.rx.direcciones();
        let (ordenes, n) = self.direccion_ordenes();
        c.escribir::<u16>(0, self.id.revision as u16);
        c.escribir::<u16>(4, 1792 / 4);
        // Descriptores largos, buffers de 4 KiB y el largo del anillo.
        let anillo = self.mac.buffers.trailing_zeros().min(12);
        c.escribir::<u32>(8, 0x100 | anillo << 4 | 0x4 << 9);
        c.escribir::<u64>(24, libres);
        c.escribir::<u64>(32, usados);
        c.escribir::<u64>(40, estado);
        c.escribir::<u64>(48, ordenes);
        c.escribir::<u8>(56, tamano(n));
        let imagen = self.poner_secciones(u, clase, &c, 192)?;
        publicar();
        self.abrir(Mascara::Contexto);
        let bus = c.bus();
        self.contexto = Some(Contexto { principal: c, info: None, _indice: None, iml: None, imagen, pnvm: Vec::new() });
        self.r.escribir64_partido(CTXT_INFO_BA, bus);
        Ok(())
    }

    fn contexto_nuevo(&mut self, u: &Ucode, clase: Clase, reinicio_total: bool) -> Result<(), Fallo> {
        if u.iml().is_empty() {
            return Err(Fallo::protocolo("el firmware no trae el cargador (IML) que este chip necesita"));
        }
        let (libres, usados, estado) = self.rx.direcciones();
        let (ordenes, n) = self.direccion_ordenes();

        // El «scratch»: 1724 bytes, los últimos 64 para un FSEQ que no se manda.
        let s = self.dma.coherente(1724)?;
        let mut banderas = 1u32 << 16 | 1 << 17 | 0xc_0000;
        if self.mac.imr {
            banderas |= 1 << 1;
        }
        if reinicio_total {
            banderas |= 1 << 30;
        }
        s.escribir::<u16>(0, self.id.revision as u16);
        s.escribir::<u16>(4, 1724 / 4);
        s.escribir::<u32>(8, banderas);
        s.copiar_a(48, &libres.to_le_bytes());
        let imagen = self.poner_secciones(u, clase, &s, 124)?;

        let info = self.dma.coherente(4096)?;
        let c = self.dma.coherente(104)?;
        c.escribir::<u64>(8, info.bus());
        c.escribir::<u64>(16, estado);
        c.escribir::<u64>(24, info.bus_en(2048));
        c.escribir::<u64>(32, info.bus_en(3072));
        c.copiar_a(52, &ordenes.to_le_bytes());
        c.copiar_a(60, &usados.to_le_bytes());
        c.escribir::<u16>(68, u16::from(tamano(n)));
        c.escribir::<u16>(70, self.mac.buffers.trailing_zeros() as u16);
        c.escribir::<u64>(88, s.bus());
        c.escribir::<u32>(96, 1660);

        let iml = self.dma.coherente(u.iml().len())?;
        iml.copiar_a(0, u.iml());
        publicar();
        self.abrir(Mascara::Contexto);
        let (en_c, en_iml) = (c.bus(), iml.bus());
        self.contexto = Some(Contexto { principal: s, info: Some(info), _indice: Some(c), iml: Some(iml), imagen, pnvm: Vec::new() });
        self.r.escribir64_partido(CTXT_INFO_ADDR, en_c);
        self.r.escribir64_partido(IML_DATA_ADDR, en_iml);
        self.r.escribir32(IML_SIZE_ADDR, u.iml().len() as u32);
        self.r.cambiar32(CTXT_INFO_BOOT_CTRL, 0, AUTO_FUNC_BOOT_ENA);
        Ok(())
    }

    /// Cuánto puede tardar el equipo en contestarle. Dice si, en vez de eso, hay
    /// que tener el enlace ocupado mientras arranca.
    fn latencia(&mut self) -> Result<bool, Fallo> {
        match (self.mac.familia, self.mac.integrado) {
            (Familia::S22000 | Familia::Ax210, false) => {
                self.r.escribir32(LTR_LONG_VAL, LTR_250US);
                Ok(false)
            }
            (Familia::S22000, true) => {
                self.escribir_prph(HPM_MAC_LTR_CSR, HPM_MAC_LTR_TODO)?;
                self.escribir_prph(HPM_UMAC_LTR, LTR_250US)?;
                Ok(false)
            }
            (Familia::Ax210, true) => {
                self.r.escribir32(MSIX_HW_CAUSA, MHW_IML);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Entrega los datos de la plataforma que el firmware pide tras dar señal de
    /// vida, y espera a que los tome. Sin ellos se le avisa igual: sigue, con la
    /// potencia que traiga de fábrica.
    ///
    /// `reducida`: la tabla de potencia que el fabricante del equipo deja en UEFI.
    pub fn entregar_pnvm(&mut self, p: Option<&Pnvm>, reducida: Option<&Pnvm>) -> Result<u32, Fallo> {
        let mut memorias = Vec::new();
        for (p, en, que) in [(p, 16usize, "el PNVM"), (reducida, 60, "la tabla de potencia reducida")] {
            let Some(p) = p else { continue };
            let Some((direccion, total)) = self.poner_trozos(&p.trozos, que, &mut memorias)? else { continue };
            let Some(c) = &self.contexto else {
                return Err(Fallo::protocolo("PNVM sin contexto de arranque"));
            };
            c.principal.copiar_a(en, &direccion.to_le_bytes());
            c.principal.copiar_a(en + 8, &total.to_le_bytes());
        }
        let Some(c) = &mut self.contexto else {
            return Err(Fallo::protocolo("PNVM sin contexto de arranque"));
        };
        c.pnvm = memorias;
        publicar();
        self.escribir_umac(UREG_DOORBELL, DOORBELL_PNVM)?;
        let fin = self.esperar_aviso(0x0c, 0xfe, 250_000)?;
        Ok(crate::datos::en32(&fin.datos, 0))
    }

    /// Deja los trozos en memoria: uno por uno con su índice, o los dos seguidos.
    /// Devuelve dónde y cuánto miden.
    fn poner_trozos(&mut self, trozos: &[Vec<u8>], que: &str, memorias: &mut Vec<Coherente>) -> Result<Option<(u64, u32)>, Fallo> {
        if self.trato.pnvm_en_trozos && !trozos.is_empty() {
            let indice = self.dma.coherente(64 * 8)?;
            let mut total = 0usize;
            for (n, t) in trozos.iter().take(64).enumerate() {
                let m = self.dma.coherente(t.len().max(1))?;
                m.copiar_a(0, t);
                indice.escribir::<u64>(8 * n, m.bus());
                total += t.len();
                memorias.push(m);
            }
            let direccion = indice.bus();
            memorias.push(indice);
            return Ok((total != 0).then_some((direccion, total as u32)));
        }
        if let [a, b] = trozos
            && a.len() + b.len() != 0
        {
            let m = self.dma.coherente(a.len() + b.len())?;
            m.copiar_a(0, a);
            m.copiar_a(a.len(), b);
            let salida = (m.bus(), (a.len() + b.len()) as u32);
            memorias.push(m);
            return Ok(Some(salida));
        }
        if !trozos.is_empty() {
            self.nota(format!("{} trae {} trozos y este firmware solo toma dos: no se entrega", que, trozos.len()));
        }
        Ok(None)
    }

    /// El estado de sueño que el firmware refleja en memoria (AX210 y después).
    pub fn sueno(&self) -> Option<u32> {
        self.contexto.as_ref().and_then(|c| c.info.as_ref()).map(|i| i.leer32(8))
    }
}
