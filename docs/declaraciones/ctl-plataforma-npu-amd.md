---
id: ctl-plataforma-npu-amd
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/npu-amd
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-npu-amd

La NPU de AMD (XDNA: AIE2 y AIE2P). Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
PCI `1022:1502` (Phoenix, Hawk Point) y `1022:17f0` (Strix, Strix Halo, Krackan). Firmware `amdnpu/<aparato>_<revisión>/npu_7.sbin` o `npu.sbin`.

- El PSP carga el firmware y la SMU la enciende; se habla por buzones.
- Contextos por columnas con su montón, unidades configuradas y órdenes; el programa compilado lo trae el cliente.
- Se apaga tras cinco segundos sin trabajos; un contexto que no contesta en dos se recupera (tres veces y queda rota).

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- Sin PASID los contextos no están aislados entre sí en la memoria.
- El PSP lee el firmware por dirección física: no pasa por la IOMMU.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Con la IOMMU traduciendo, el firmware no valida y el arranque falla diciéndolo: falta que el núcleo dé la dirección física o una traducción idéntica para ese búfer.
- Aislamiento entre contextos (PASID).
- La NPU siguiente (AIE4) no tiene regla.
- Probarlo con la NPU.
