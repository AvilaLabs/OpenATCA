pragma SPARK_Mode (Off);

with Ada.Command_Line;
with Dis_Run;

procedure Dis_Spark is
   Code : Natural;
begin
   Dis_Run.Main (Code);
   if Code /= 0 then
      Ada.Command_Line.Set_Exit_Status (Ada.Command_Line.Exit_Status (Code));
   end if;
end Dis_Spark;
