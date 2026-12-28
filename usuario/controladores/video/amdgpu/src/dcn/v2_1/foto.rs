//! Lo que dejó el firmware: los registros de configuración de cada tubería y
//! salida, guardados tal cual para poder volver exactamente a ellos.

use alloc::vec::Vec;

use super::calculo::Eje;
use super::registros::*;
use super::{doce, gama, relojes, tuberia};
use crate::interfaz::R;

/// Rangos (primero, último) de configuración de una tubería, por bloque. Las
/// direcciones, el control y los relojes van aparte porque su orden importa.
const DE_HUBP: [(u32, u32); 9] = [
    (HUBP_FORMATO, HUBP_MOSAICO),
    (HUBP_VISTA_INICIO, HUBP_PEDIDOS_C),
    (HUBP_AJUSTE_DB, HUBP_AJUSTE),
    (HUBP_PASO, HUBP_VMID),
    (HUBP_SUPERFICIE, HUBP_CAMBIO),
    (HUBP_EXPANSION, HUBP_APERTURA_ALTA),
    (HUBP_TLB, HUBP_LIMITE_DRQ),
    (HUBP_RETORNO, HUBP_RETORNO),
    (CURSOR_CONTROL, CURSOR_DESTINO),
];
const DE_DPP: [(u32, u32); 14] = [
    (DPP_FORMATO, DPP_LLAVE),
    (DPP_ALFA_2BITS, DPP_ALFA_2BITS),
    (DPP_CURSOR, DPP_CURSOR_ESCALA),
    (ESC_TOMAS, ESC_V_INICIO2),
    (ESC_NEGRO, ESC_NEGRO),
    (ESC_AUTO, ESC_SOBRE_TB),
    (ESC_DEST_INICIO, LB_MEMORIA),
    (COLOR_CONTROL, COLOR_ICSC),
    (COLOR_GAMUT, COLOR_GAMUT + 6),
    (COLOR_DGAM, COLOR_DGAM),
    (COLOR_BLND, COLOR_BLND),
    (COLOR_HDR, COLOR_HDR),
    (COLOR_SHAPER, COLOR_SHAPER),
    (COLOR_3D, COLOR_3D),
];
const DE_MPCC: [(u32, u32); 1] = [(MPCC_ARRIBA, MPCC_FONDO_B)];

/// Lo propio de cada salida (OPP y MPC de salida, tiempos globales).
const DE_OPP: [(u32, u32); 3] = [(FMT_LIMITE_R, FMT_BITS + 3), (FMT_LIMITE, FMT_LIMITE), (OPPBUF, OPPBUF)];
const DE_MPC_SALIDA: [(u32, u32); 1] = [(MPC_SALIDA, MPC_DENORM_B)];
const DE_OTG: [(u32, u32); 1] = [(OTG_VSTARTUP, OTG_VREADY)];
/// Paquetes y control de HDMI del codificador.
const DE_DIG: [(u32, u32); 5] = [
    (HDMI_CONTROL, HDMI_CONTROL),
    (HDMI_VBI, HDMI_GENERICOS),
    (HDMI_LINEA_23, HDMI_DB),
    (HDMI_LINEA_01, HDMI_LINEA_01),
    (HDMI_GC, HDMI_GC),
];

type Guardados = Vec<(u32, u32)>;

fn guardar(p: Puerto, rangos: &[(u32, u32)], paso: u32, i: usize) -> Guardados {
    rangos.iter().flat_map(|&(a, b)| a..=b).map(|r| inst(r, paso, i)).map(|r| (r, p.l(r))).collect()
}

fn reponer(p: Puerto, g: &Guardados) {
    g.iter().for_each(|&(r, v)| p.e(r, v));
}

#[derive(Clone, Debug)]
pub struct FotoTuberia {
    pub cual: usize,
    configuracion: Guardados,
    direccion: u64,
    control: u32,
    modo_escala: u32,
    /// En DCE 12, donde lo anterior no existe.
    propia: Option<doce::Foto>,
}

impl FotoTuberia {
    pub fn tomar(p: Puerto, i: usize) -> FotoTuberia {
        let h = |r| p.l(inst(r, PASO_HUBP, i));
        let mut configuracion = guardar(p, &DE_HUBP, PASO_HUBP, i);
        configuracion.extend(guardar(p, &DE_DPP, PASO_DPP, i));
        configuracion.extend(guardar(p, &DE_MPCC, PASO_MPCC, i));
        FotoTuberia {
            cual: i,
            configuracion,
            direccion: u64::from(h(HUBP_DIR_ALTA) & 0xffff) << 32 | u64::from(h(HUBP_DIR_BAJA)),
            control: h(HUBP_CONTROL),
            modo_escala: p.l(inst(ESC_MODO, PASO_DPP, i)),
            propia: doce::es(p).then(|| doce::Foto::tomar(p, i)),
        }
    }

    /// Vuelve a dejar la tubería como estaba. Con la salida bloqueada.
    pub fn poner(&self, p: Puerto) -> R<()> {
        let i = self.cual;
        if let Some(f) = &self.propia {
            return f.poner(p, i);
        }
        tuberia::energizar(p, i, None)?;
        reponer(p, &self.configuracion);
        let g = |r| p.l(inst(r, PASO_DPP, i));
        let mut modo = self.modo_escala & 7;
        if modo != 0 && modo != 6 {
            // El firmware escalaba: sus coeficientes no se pueden leer, se
            // calculan otros para las mismas tomas y razones.
            let tomas = g(ESC_TOMAS);
            tuberia::cargar_filtro(p, i, 0, &Eje { razon: g(ESC_V_RAZON) >> 5, inicio: 0, tomas: (tomas & 7) + 1 });
            tuberia::cargar_filtro(p, i, 1, &Eje { razon: g(ESC_H_RAZON) >> 5, inicio: 0, tomas: (tomas >> 4 & 7) + 1 });
            modo |= (g(ESC_MODO) >> 12 & 1 ^ 1) << 8;
        }
        p.e(inst(ESC_MODO, PASO_DPP, i), modo);
        // La curva de salida que hubiera puesto este manejador se quita.
        gama::poner(p, i, None)?;
        tuberia::direccion(p, i, self.direccion, false);
        p.e(inst(HUBP_CONTROL, PASO_HUBP, i), self.control & !(HUBP_AGOTADO | HUBP_AGOTADO_LIMPIAR));
        Ok(())
    }
}

/// Una salida que el firmware dejó encendida.
#[derive(Clone, Debug)]
pub struct FotoSalida {
    pub tuberias: Vec<FotoTuberia>,
    registros: Guardados,
    codificador: Guardados,
    vtg: (u32, u32),
}

impl FotoSalida {
    pub fn tomar(p: Puerto, otg: usize, opp: usize, fe: usize, tuberias: &[usize]) -> FotoSalida {
        let mut registros = guardar(p, &DE_OPP, PASO_OPP, opp);
        registros.extend(guardar(p, &DE_MPC_SALIDA, PASO_MPC_SALIDA, opp));
        registros.extend(guardar(p, &[(MPC_CSC, MPC_CSC)], PASO_MPC_CSC, opp));
        registros.extend(guardar(p, &DE_OTG, PASO_OTG, otg));
        let vtg = inst(VTG_CONTROL, 1, otg);
        FotoSalida {
            tuberias: tuberias.iter().map(|&i| FotoTuberia::tomar(p, i)).collect(),
            registros,
            codificador: guardar(p, &DE_DIG, PASO_DIG, fe),
            vtg: (vtg, p.l(vtg)),
        }
    }

    /// Repone planos y ajustes. Con la salida encendida y bloqueada.
    pub fn poner(&self, p: Puerto) -> R<()> {
        self.tuberias.iter().try_for_each(|t| t.poner(p))?;
        reponer(p, &self.registros);
        p.c(self.vtg.0, !VTG_ENCENDIDO, self.vtg.1);
        Ok(())
    }

    /// Los paquetes de HDMI, después de quitar el silencio.
    pub fn poner_codificador(&self, p: Puerto) {
        reponer(p, &self.codificador);
    }
}

/// Lo que es de todas las salidas: marcas de memoria y relojes.
#[derive(Clone, Debug)]
pub struct FotoComun {
    marcas: Guardados,
    pub disp_khz: u32,
    pub dpp_khz: u32,
    divisores: Vec<(u32, u32)>,
    /// Bases de tiempo: solo se pierden con la energía.
    bases: Vec<(u32, u32)>,
    base_lector: u32,
}

impl FotoComun {
    pub fn tomar(p: Puerto) -> FotoComun {
        let mut marcas = guardar(p, &[(ARB_PEDIDOS_DF, ARB_SATURACION), (ARB_ESTADO_DRAM, ARB_ESTADO_DRAM)], 0, 0);
        for juego in 0..4 {
            marcas.extend(guardar(p, &[(MARCA_URGENTE, MARCA_CAMBIO_DRAM)], PASO_MARCAS, juego));
        }
        marcas.extend(guardar(p, &[(FRACCION_URGENTE, FRACCION_URGENTE + 7)], 0, 0));
        let (disp_khz, dpp_khz) = relojes::actuales(p);
        let divisores = p.tuberias().map(|i| DPPCLK_DTO + i as u32).chain([DPPCLK_DTO_CONTROL]).map(|r| (r, p.lr(r))).collect();
        let bases = [BASE_MICROSEGUNDO, CAMBIO_DISPCLK, REFERENCIA].map(|r| (r, p.lr(r))).to_vec();
        FotoComun { marcas, disp_khz, dpp_khz, divisores, bases, base_lector: p.l(BASE_HUBBUB) }
    }

    /// Lo que hace falta antes de encender nada si se perdió la energía.
    pub fn poner_bases(&self, p: Puerto) {
        self.bases.iter().for_each(|&(r, v)| p.er(r, v));
        p.e(BASE_HUBBUB, self.base_lector);
        reponer(p, &self.marcas);
    }

    /// El valor de una marca de agua del juego A que dejó el firmware.
    pub fn marca(&self, r: u32) -> u32 {
        self.marcas.iter().find(|m| m.0 == r).map_or(0, |m| m.1 & 0xffff)
    }

    pub fn poner(&self, p: Puerto) -> R<()> {
        reponer(p, &self.marcas);
        self.divisores.iter().for_each(|&(r, v)| p.er(r, v));
        let (disp, dpp) = relojes::actuales(p);
        if self.dpp_khz != 0 && !relojes::parecidos(dpp, self.dpp_khz) {
            relojes::poner_dpp(p, self.dpp_khz)?;
        }
        if self.disp_khz != 0 && !relojes::parecidos(disp, self.disp_khz) {
            relojes::poner_disp(p, self.disp_khz)?;
        }
        Ok(())
    }
}
