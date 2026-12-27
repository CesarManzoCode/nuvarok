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

Lo común de las gráficas Intel de gen 9 a Xe3: memoria, pantalla, energía, motores y el
controlador de la familia [video](video.md). Cada módulo ([gen9](ctl-video-intel-gen9.md),
[xe](ctl-video-intel-xe.md)) pone su chip y su `Plataforma` (PLL y PHY). El VBT, el OpRegion, el
GMBUS y el AUX son de [intel-pantalla](intel-pantalla.md). Investigación:
[I-090](../investigacion/externa/I-090.md) y, los motores,
[I-125](../investigacion/externa/I-125.md). No se ha probado en ninguna gráfica.

## Qué hace y qué promete

- **Memoria.** GGTT (lo que puso el firmware no se toca), PPGTT de 48 bits con el formato de cada
  generación, memoria del sistema o LMEM por el BAR 2 (desde DG2, en páginas de 64 KiB). PAT y MOCS
  propios, con lo compartido sin caché. `importar` usa memoria de otra gráfica: las integradas la
  muestran; una tarjeta solo la copia (`mostrable`).
- **Pantalla.** Lee lo que dejó el firmware (modo, enlace, planos, reparto del DBuf) y apaga PSR,
  PSR2 y Panel Replay si venían encendidos. Hasta 2 pantallas, primario, superpuesto, cursor y gama.
  HDMI/DVI y DisplayPort/eDP de un solo flujo (SST) a 8 bits RGB, entrenamiento del enlace,
  brillo del panel, sonido, conexión en caliente por sondeo. Un cambio se valida entero; si falla
  al ponerlo se vuelve a lo anterior.
- **Energía.** DMC cargado (sin estados DC), CDCLK repuesto al despertar, suspender y reanudar.
  Hasta DG1, RC6 y frecuencia por registros; desde DG2 los lleva el GuC (SLPC y su reposo), y
  `fijar_perfil` se lo pide. Una tarjeta guarda su memoria antes de dormir: los búferes, con el
  motor de copias; el resto, con el procesador.
- **Motores** (`motor.rs`). Copias, dibujo y cómputo: hasta DG1 por execlists; desde DG2 por el GuC
  (`guc.rs`: carga, ADS, canal CT, contextos, avisos), uno por GT. Un contexto del módulo por motor y
  los de cada cliente, con su espacio y sus órdenes sin privilegio. Un solo trabajo en vuelo entre
  todos los motores. El que se cuelga falla: se quita su contexto (y se reinicia su motor); si no
  basta, se reinicia el GT y los contextos vuelven sin estrenar. Remedios del hardware en
  `remedios.rs`.
- **HuC.** Lo autentica el GuC de su GT (de Meteor Lake en adelante); en una DG2 lo carga el GSC
  (`gsc.rs`) cuando se pide con `Copias::asegurar_huc`. Si falta, solo se avisa.
- **2D.** Llenar y copiar con el motor de copias (XY_COLOR_BLT hasta DG1, XY_FAST_COLOR_BLT desde
  DG2); mezclar, escalar, convertir y los píxeles de 64 bits, con las unidades de cálculo.
- **Dibujo.** `dibujar` traduce un `Cuadro` a tres pasadas de cómputo por tandas de 1024 triángulos
  (`dibujo.rs`): GPGPU_WALKER hasta gen 12, COMPUTE_WALKER desde DG2. Color, textura, textura con
  alfa, mezclas, profundidad (D32F lineal), descarte, ventana y recorte. Los sombreadores están en
  `sombreadores/`: fuente GLSL, binario por generación y `generar.py`, que los rehace.
- **Comprobaciones.** «Aceleración» llena, copia y mezcla; «Dibujo» pinta un triángulo; las dos miran
  los píxeles.

## Lo que falta (y qué contesta)

| Parte | Qué pasa hoy |
|---|---|
| Sombreadores propios del programa en `dibujar` (`Sombreado::Propios`) | `NoSoportado` |
| Dibujar con la parte 3D fija (rasterizador, mosaicos, MSAA, compresión) | todo se dibuja con cómputo |
| Más de un trabajo en vuelo; prioridades y desalojo entre clientes | el siguiente espera al anterior |
| Más de un motor de cómputo a la vez (DG2 tiene 4) | todas las rodajas van al primero |
| Firmware del GSC desde Meteor Lake (protección de contenido) | no se carga |
| Lista de registros que un cliente puede tocar en sus órdenes; remedios 3D de estado nulo de gen 9 y los de 0x6210, 0x6604 y 0xe5f4 desde DG2 | el hardware ignora lo que no permite |
| Lo que el GuC copia de un motor colgado, y su registro | no se muestra; el fallo da cabeza y cola |
| Caché en lo que la gráfica comparte con el procesador | todo sin caché: correcto, más lento |
| LMEM por encima de lo que enseña el BAR 2 (sin BAR grande) | no se reparte |
| Decodificar y codificar (VDBOX, VEBOX) | sin `codecs`; `NoSoportado` |
| MST | solo el primer monitor de la cadena |
| DSC, DP 2.x (UHBR, 128b/132b) | se queda en HBR3 y sin compresión |
| USB-C en modo DisplayPort y Thunderbolt (TC), PHY y PLL MG/DKL | esos puertos no se programan |
| Encender PSR/PSR2/Panel Replay, FBC, estados DC | apagados |
| HDR, matriz de color, frecuencia variable, YCbCr, más de 8 bits | `NoSoportado` |
| Girar y escalar planos, llenar píxeles de 64 bits en 2D | `NoSoportado` |
| Marcas de agua de niveles 1 en adelante y SAGV | solo el nivel 0; SAGV apagado |
| Interrupciones (vsync, enchufado) | se sondea; sin `ConAviso` |
| Temperaturas, ventiladores y consumo | `medidas` solo da relojes |
| Entradas de solo lectura en gen11 y gen12 (el hardware falla con ellas) | el mapa queda con escritura |

## Se toca libremente
Los textos, los plazos y los tamaños de anillo y de lote.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- El motor de copias se crea después de `firmware::leer`: antes no están apartados en la GGTT los
  sitios de lo que se ve, y pisarlos deja la pantalla con basura.
- Ningún búfer se suelta sin `terminar`: el motor escribiría en memoria ya repartida.
- La imagen de contexto (`contexto.rs`) lleva registros en posiciones fijas que cambian por
  generación: el índice de `CTX_*` sale del orden de las tablas.
- Los parámetros de los sombreadores (`motor::pedido`, `dibujo::preparar`) van en el orden de sus
  estructuras GLSL (`componer.comp`, `dibujo.glsl`): se cambian juntos y se regeneran los binarios.
- El código del taller de un cliente está en su espacio y puede cambiarlo: se vuelve a poner antes de
  cada uso.
- Un número de contexto del GuC solo se reutiliza después de su aviso de baja.

## Pruebas
No tiene pruebas automáticas.
