---
id: intel-graficas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-graficas
depende_de: [biblioteca, controlador, intel-pantalla, pantalla]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# intel-graficas

Lo común de las gráficas Intel de gen 9 a Xe3: memoria, pantalla, energía, motor de copias y el
controlador de la familia [video](video.md). Cada módulo ([gen9](ctl-video-intel-gen9.md),
[xe](ctl-video-intel-xe.md)) pone su chip y su `Plataforma` (PLL y PHY). El VBT, el OpRegion, el
GMBUS y el AUX son de [intel-pantalla](intel-pantalla.md). Investigación:
[I-090](../investigacion/externa/I-090.md). No se ha probado en ninguna gráfica.

## Qué hace y qué promete

- **Memoria.** GGTT (lo que puso el firmware no se toca), memoria del sistema o LMEM por el BAR 2.
- **Pantalla.** Lee lo que dejó el firmware (modo, enlace, planos, reparto del DBuf) y apaga PSR,
  PSR2 y Panel Replay si venían encendidos. Hasta 2 pantallas, primario, superpuesto, cursor y gama.
  HDMI/DVI y DisplayPort/eDP de un solo flujo (SST) a 8 bits RGB, entrenamiento del enlace,
  brillo del panel, sonido, conexión en caliente por sondeo. Un cambio se valida entero; si falla
  al ponerlo se vuelve a lo anterior.
- **Energía.** DMC cargado (sin estados DC), CDCLK repuesto al despertar, RC6 (antes de DG2),
  frecuencias y perfil por RPS, suspender y reanudar.
- **Copias** (gen 9 a 12, también DG1). Motor BCS por execlists: llenar y copiar entre superficies
  de 16 o 32 bits; espacios de cliente (PPGTT de 48 bits) con órdenes de copia propias, sin
  privilegio; un trabajo en vuelo; el que se cuelga falla y el motor se reinicia. Comprobación
  propia en «Aceleración».

## Lo que falta (y qué contesta)

| Parte | Qué pasa hoy |
|---|---|
| GuC y HuC (su firmware y la comunicación); sin ellos no hay motores desde DG2 | sin `operaciones` ni `motores`; `NoSoportado` |
| Dibujo con las unidades de cómputo o 3D (`dibujar`), motores de render y cómputo | `NoSoportado` |
| Decodificar y codificar (VDBOX, VEBOX) | sin `codecs`; `NoSoportado` |
| MST | solo el primer monitor de la cadena |
| DSC, DP 2.x (UHBR, 128b/132b) | se queda en HBR3 y sin compresión |
| USB-C en modo DisplayPort y Thunderbolt (TC), PHY y PLL MG/DKL | esos puertos no se programan |
| Encender PSR/PSR2/Panel Replay, FBC, estados DC | apagados |
| HDR, matriz de color, frecuencia variable, YCbCr, más de 8 bits | `NoSoportado` |
| Girar y escalar planos, mezclar, escalar y convertir en 2D | `NoSoportado` |
| Marcas de agua de niveles 1 en adelante y SAGV | solo el nivel 0; SAGV apagado |
| Interrupciones (vsync, enchufado) | se sondea; sin `ConAviso` |
| Temperaturas, ventiladores y consumo | `medidas` solo da relojes |
| Entradas de solo lectura en gen11 y gen12 (el hardware falla con ellas) | el mapa queda con escritura |
| Memoria de la tarjeta (DG1) tras S3 | los búferes vuelven sin contenido y no se avisa como perdidos |

## Se toca libremente
Los textos, los plazos y los tamaños de anillo y de lote.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- El motor de copias se crea después de `firmware::leer`: antes no están apartados en la GGTT los
  sitios de lo que se ve, y pisarlos deja la pantalla con basura.
- Ningún búfer se suelta sin `terminar`: el motor escribiría en memoria ya repartida.
- La imagen de contexto (`motor.rs`) lleva registros en posiciones fijas que cambian por
  generación: el índice de `CTX_*` sale del orden de las tablas.
- Gen 8 usa otra imagen de contexto y gen 12.55 otro envío: no basta ampliar `motor::hay`.

## Pruebas
No tiene pruebas automáticas.
