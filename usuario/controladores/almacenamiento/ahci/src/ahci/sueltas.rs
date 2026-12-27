//! Lo que un disco ATA hace además de leer, escribir y vaciar: descartar, decir
//! su salud, correr una orden cruda y ahorrar energía en el enlace.

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, Rango, RegistrosAta, RespuestaCruda, Salud};

use super::*;

/// Bloques de rangos en un descarte: con más, algún disco tarda de más.
const MAX_BLOQUES_DESCARTE: usize = 8;
const LIMITE_SUELTA: Duracion = Duracion::desde_s(10);

impl PuertoSata {
    /// Una orden suelta, una sola vez: si el disco la rechaza no se repite ni se
    /// reinicia el enlace. Sin datos, contesta con los registros que dejó.
    fn suelta(&mut self, r: &RegistrosAta, extendida: bool, escribir: bool, prd: Vec<(u64, u32)>, limite: Duracion) -> Result<RegistrosAta, FalloOrden> {
        if self.motor.is_none() {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "el puerto no tiene memoria de DMA"));
        }
        if self.caido {
            self.recuperar("el puerto estaba caído antes de la orden")?;
        }
        let sin_datos = prd.is_empty();
        let o = Orden { fis: ata::mas::fis_de(r, extendida), escribir, prd, lba: r.lba, sectores: u32::from(r.cuenta), cdb: None };
        let fin = self.correr(core::slice::from_ref(&o), false, limite);
        let tfd = self.rd(preg::TFD);
        let quedo = RegistrosAta { orden: tfd as u8, caracteristicas: (tfd >> 8) as u16 & 0xFF, ..RegistrosAta::default() };
        let Err(detalle) = fin else {
            self.comandos += 1;
            return Ok(if sin_datos { ata::mas::registros_de(&self.fis_d2h()) } else { quedo });
        };
        if self.soltar_error() {
            let texto = format!("el disco rechazó la orden {:#04x} (estado {:#04x}, error {:#04x})", r.orden, quedo.orden, quedo.caracteristicas);
            self.anotar(texto.clone());
            let registros = RespuestaCruda::Ata(ata::mas::registros_de(&self.fis_d2h()));
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, texto).con_respuesta(registros));
        }
        self.errores += 1;
        self.fallo_completo(detalle.clone());
        self.recuperar(&detalle)?;
        Err(FalloOrden::nuevo(ClaseFallo::Aparato, detalle))
    }

    /// Una orden cruda sobre memoria del servicio.
    pub fn cruda(&mut self, r: &RegistrosAta, extendida: bool, escribir: bool, tramos: &[Tramo], largo: u64, plazo_ms: u32) -> Result<RegistrosAta, FalloOrden> {
        let prd = self.prd_de(tramos, largo)?;
        let limite = if plazo_ms == 0 { LIMITE_VACIAR } else { Duracion::desde_ms(u64::from(plazo_ms)) };
        // Nadie sabe qué hizo: por si dejó algo en la caché.
        self.sucio |= escribir;
        self.suelta(r, extendida, escribir, prd, limite)
    }

    pub fn detalle_id(&self) -> ata::mas::Detalle {
        ata::mas::detalle(&self.crudo)
    }

    /// Sectores por rango y rangos por orden de un descarte; 0 si no descarta.
    pub fn limites_descarte(&self) -> (u32, u32) {
        if !self.usable() || !self.id.as_ref().is_some_and(|i| i.trim && i.lba48) || self.rareza.sin_descarte {
            return (0, 0);
        }
        let bloques = usize::from(self.detalle_id().bloques_trim).clamp(1, MAX_BLOQUES_DESCARTE);
        let rangos = (bloques * ata::mas::RANGOS_POR_BLOQUE) as u32;
        // 128 MiB en rangos de 65535 sectores de 512 bytes son 4.
        (ata::mas::SECTORES_POR_RANGO, if self.rareza.descarte_corto { 4 } else { rangos })
    }

    /// Le dice al disco qué sectores ya no se usan.
    pub fn descartar(&mut self, rangos: &[Rango]) -> Result<(), FalloOrden> {
        let (sectores, cuantos) = self.limites_descarte();
        if cuantos == 0 {
            return Err(FalloOrden::no_soportado("descartar"));
        }
        let total = self.sectores();
        if let Some(r) = rangos.iter().find(|r| r.lba.checked_add(r.sectores).is_none_or(|fin| fin > total)) {
            return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, format!("{} sectores desde el {} en un disco de {}", r.sectores, r.lba, total)));
        }
        let partidos = scsi::datos::partir_rangos(rangos, sectores);
        for tanda in partidos.chunks(cuantos as usize) {
            let lista = ata::mas::lista_trim(tanda);
            self.llenar_bufer(&lista)?;
            let tramo = self.tramo_bufer(lista.len())?;
            let o = Orden {
                fis: ata::mas::fis_trim((lista.len() / 512) as u16),
                escribir: true,
                prd: vec![(tramo.bus, lista.len() as u32)],
                lba: tanda[0].0,
                sectores: tanda[0].1,
                cdb: None,
            };
            self.orden_simple(o, LIMITE_ORDEN)?;
            self.sucio = true;
        }
        Ok(())
    }

    /// 512 bytes que contesta una orden, si la contesta.
    fn bloque(&mut self, r: &RegistrosAta, extendida: bool) -> Result<Vec<u8>, FalloOrden> {
        let tramo = self.tramo_bufer(512)?;
        self.suelta(r, extendida, false, vec![(tramo.bus, 512)], LIMITE_SUELTA)?;
        Ok(self.copiar_bufer(512)?)
    }

    pub fn salud(&mut self) -> Result<Salud, FalloOrden> {
        use ata::smart::{PAGINAS_ESTADISTICAS, REGISTRO_ESTADISTICAS, registros_registro, registros_smart, suborden, veredicto};
        let d = self.detalle_id();
        if !d.smart {
            return Err(FalloOrden::no_soportado("SMART"));
        }
        if !d.smart_activo {
            self.suelta(&registros_smart(suborden::ACTIVAR), false, false, Vec::new(), LIMITE_SUELTA)?;
        }
        let datos = self.bloque(&registros_smart(suborden::DATOS), false)?;
        let umbrales = self.bloque(&registros_smart(suborden::UMBRALES), false).ok();
        let bien = self.suelta(&registros_smart(suborden::ESTADO), false, false, Vec::new(), LIMITE_SUELTA).ok().and_then(|r| veredicto(&r));
        let mut paginas: Vec<(u8, Vec<u8>)> = Vec::new();
        if d.registros {
            for p in PAGINAS_ESTADISTICAS {
                match self.bloque(&registros_registro(REGISTRO_ESTADISTICAS, u16::from(p)), true) {
                    Ok(b) => paginas.push((p, b)),
                    // Sin la primera no tiene el registro: no se insiste.
                    Err(_) if paginas.is_empty() => break,
                    Err(_) => {}
                }
            }
        }
        Ok(ata::smart::salud(Some(&datos), umbrales.as_deref(), bien, |p| paginas.iter().find(|x| x.0 == p).map(|x| x.1.as_slice())))
    }

    // --- Ahorro del enlace ---------------------------------------------------------------------

    /// Cuánto puede dormir el enlace entre una orden y otra.
    pub fn ahorrar(&mut self, cuanto: Ahorro) -> Result<(), FalloOrden> {
        if cuanto == Ahorro::DormirYa {
            if self.sucio {
                self.vaciar()?;
            }
            let r = RegistrosAta { orden: ata::mas::orden::REPOSO_YA, aparato: 0x40, ..RegistrosAta::default() };
            return self.suelta(&r, false, false, Vec::new(), LIMITE_ORDEN).map(|_| ());
        }
        if self.pmp.is_some() {
            return Err(FalloOrden::no_soportado("el ahorro del enlace detrás de un multiplicador"));
        }
        if matches!(cuanto, Ahorro::Medio | Ahorro::Maximo) {
            if self.rareza.sin_ahorro {
                return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, "este modelo falla si su enlace ahorra energía"));
            }
            if self.comp.cap & cap::SALP == 0 || !self.detalle_id().hipm {
                return Err(FalloOrden::no_soportado("bajar el enlace (ALPM)"));
            }
        }
        self.ahorro = cuanto;
        self.aplicar_ahorro()
    }

    fn aplicar_ahorro(&mut self) -> Result<(), FalloOrden> {
        // Qué estados se prohíben en `SCTL.IPM`: 1 parcial, 2 slumber, 4 DevSleep.
        let (prohibe, alpe, asp) = match self.ahorro {
            Ahorro::Medio => (2 | 4, true, false),
            Ahorro::Maximo => (0, true, true),
            Ahorro::ComoEstaba | Ahorro::Ninguno | Ahorro::DormirYa => (3, false, false),
        };
        let d = self.detalle_id();
        let maximo = self.ahorro == Ahorro::Maximo;
        self.dormir_enlace(maximo && d.devsleep)?;
        if d.dipm && maximo != d.dipm_activo {
            self.caracteristica_sata(maximo, ata::mas::caracteristica::SATA_AHORRO_DEL_APARATO)?;
        }
        self.wr(preg::SCTL, prohibe << 8);
        let poner = if alpe { cmd::ALPE } else { 0 } | if asp { cmd::ASP } else { 0 };
        self.comp.mmio.modificar(self.base() + preg::CMD, cmd::ALPE | cmd::ASP, poner);
        Ok(())
    }

    fn caracteristica_sata(&mut self, activar: bool, cual: u8) -> Result<(), FalloOrden> {
        use ata::mas::caracteristica::{SATA_NO, SATA_SI};
        let r = RegistrosAta {
            orden: ata::mas::orden::FIJAR_CARACTERISTICA,
            caracteristicas: u16::from(if activar { SATA_SI } else { SATA_NO }),
            cuenta: u16::from(cual),
            ..RegistrosAta::default()
        };
        self.suelta(&r, false, false, Vec::new(), LIMITE_SUELTA).map(|_| ())
    }

    /// DevSleep: el controlador apaga el enlace tras un segundo sin órdenes.
    fn dormir_enlace(&mut self, activar: bool) -> Result<(), FalloOrden> {
        const ADSE: u32 = 1 << 0;
        const DSP: u32 = 1 << 1;
        /// Lo que tarda en despertar (20 ms) y lo mínimo que dura (10 ms): los
        /// valores nominales de la norma.
        const TIEMPOS: u32 = 20 << 2 | 10 << 10;
        const ESPERA_MS: u32 = 1000;
        if self.comp.cap2 & (cap2::SDS | cap2::SADM) != cap2::SDS | cap2::SADM {
            return Ok(());
        }
        let v = self.rd(preg::DEVSLP);
        if v & DSP == 0 || (v & ADSE != 0) == activar {
            return Ok(());
        }
        if !activar {
            self.wr(preg::DEVSLP, v & !ADSE);
            return self.caracteristica_sata(false, ata::mas::caracteristica::SATA_DEVSLEEP);
        }
        self.caracteristica_sata(true, ata::mas::caracteristica::SATA_DEVSLEEP)?;
        // El registro solo se cambia con el puerto detenido.
        if !self.detener(false) {
            self.arrancar();
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el puerto no se detuvo para programar DevSleep"));
        }
        let multiplicador = (v >> 25 & 0xF) + 1;
        let espera = (ESPERA_MS / multiplicador).min(0x3FF);
        self.wr(preg::DEVSLP, v & !0x01FF_FFFC | TIEMPOS | espera << 15 | ADSE);
        self.arrancar();
        Ok(())
    }

    /// Tras un `COMRESET`, que devuelve el enlace a su estado de siempre.
    pub(super) fn reponer_ahorro(&mut self) {
        if matches!(self.ahorro, Ahorro::Medio | Ahorro::Maximo)
            && let Err(f) = self.aplicar_ahorro()
        {
            self.ahorro = Ahorro::ComoEstaba;
            self.anotar(format!("no se pudo reponer el ahorro del enlace: {}", f));
        }
    }
}
